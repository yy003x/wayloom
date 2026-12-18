use strict;
use warnings;
use autodie qw(open close);

my ($archive, $progress) = @ARGV;
open my $image, '<:raw', $archive;
my $size = -s $image;
die "飞连镜像为空\n" unless $size;
my ($sent, $reported) = (0, -1);
while (1) {
    my $bytes = read($image, my $chunk, 256 * 1024);
    die "读取飞连镜像失败: $!" unless defined $bytes;
    last unless $bytes;
    print STDOUT $chunk or die "传送飞连镜像失败: $!";
    $sent += $bytes;
    my $percent = int(100 * $sent / $size);
    if ($percent != $reported) {
        open my $phase, '>', $progress;
        print {$phase} "正在向 Docker 传送飞连镜像（$percent%）\n" or die $!;
        close $phase;
        $reported = $percent;
    }
}
close STDOUT;
open my $phase, '>', $progress;
print {$phase} "等待 Docker 完成镜像导入\n" or die $!;
close $phase;
