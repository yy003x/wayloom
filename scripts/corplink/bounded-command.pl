use strict;
use warnings;
use Errno qw(EINTR);
use POSIX qw(_exit WNOHANG);
use Time::HiRes qw(clock_gettime CLOCK_MONOTONIC sleep);

my $seconds = shift;
my $pid = fork();
defined $pid or die "无法启动 @ARGV: $!";
if (!$pid) {
    exec { $ARGV[0] } @ARGV or do { warn "无法执行 @ARGV: $!\n"; _exit(127) };
}

# 由父进程计时。Docker 可以自定义信号处理，但不能忽略父进程发出的 KILL。
my $deadline = clock_gettime(CLOCK_MONOTONIC) + $seconds;
while (1) {
    my $ended = waitpid($pid, WNOHANG);
    if ($ended == $pid) {
        my $status = $?;
        exit(($status & 127) ? 128 + ($status & 127) : $status >> 8);
    }
    if ($ended < 0) {
        next if $! == EINTR;
        die "等待子进程失败: $!";
    }
    if (clock_gettime(CLOCK_MONOTONIC) >= $deadline) {
        kill 'KILL', $pid;
        while (waitpid($pid, 0) < 0) { next if $! == EINTR; die "回收子进程失败: $!" }
        warn "$ARGV[0] 超过 $seconds 秒未完成\n";
        exit 124;
    }
    sleep 0.05;
}
