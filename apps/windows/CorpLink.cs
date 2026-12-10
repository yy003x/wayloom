using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.IO.Pipes;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace Wayloom {
    internal static class CorpLink {
        static readonly string Root = Path.Combine(Runtime.Data, "corplink");
        static readonly string Selection = Path.Combine(Root, "company.txt");
        static readonly string Bundle = Path.Combine(Runtime.Base, "corplink-vm");
        static readonly string Auth = "http://127.0.0.1:18080/";
        static readonly object LogLock = new object();
        static Process vm;
        static VmJob job;
        static NamedPipeClientStream serial;
        static Task reader;
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool GetNamedPipeServerProcessId(Microsoft.Win32.SafeHandles.SafePipeHandle pipe,out uint pid);
        static string active, log;
        static volatile bool booted;
        internal static bool Started { get { return vm != null; } }
        internal static string Company { get { return File.Exists(Selection) ? File.ReadAllText(Selection) : ""; } }

        static string Folder(string company) {
            using (var sha = SHA256.Create()) {
                string hash = BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(company))).Replace("-","").ToLowerInvariant();
                return Path.Combine(Root, hash);
            }
        }
        static void EnsurePort(int port) {
            var socket = new TcpListener(IPAddress.Loopback, port);
            socket.ExclusiveAddressUse = true;
            try { socket.Start(); }
            catch (SocketException e) { throw new IOException("本机端口 "+port+" 已被占用。若原 Docker 版飞连正在运行，请先停止它。", e); }
            finally { socket.Stop(); }
        }
        static void PrepareDisk(string disk) {
            if (File.Exists(disk)) return;
            string tmp = disk+"."+Guid.NewGuid().ToString("N");
            try {
                using (var source = File.OpenRead(Path.Combine(Bundle,"empty.ext4.gz")))
                using (var input = new GZipStream(source,CompressionMode.Decompress))
                using (var output = new FileStream(tmp,FileMode.CreateNew,FileAccess.Write,FileShare.None)) {
                    input.CopyTo(output);
                    output.Flush(true);
                }
                File.Move(tmp,disk);
            } finally { File.Delete(tmp); }
        }
        static void PrepareSeed(string dir,string company,string seed) {
            string config = Path.Combine(dir,"config.json");
            if (!File.Exists(config)) {
                var data = Runtime.Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(Path.Combine(Runtime.Base,"corplink.example.json")));
                data["company_name"] = company;
                Runtime.Write(config,Runtime.Json.Serialize(data));
            }
            var args = new List<string> {"-cf",seed,"-C",dir,"config.json"};
            if (File.Exists(Path.Combine(dir,"control-ca.pem"))) args.Add("control-ca.pem");
            foreach (string cookie in Directory.GetFiles(dir,"*_cookies.json"))
                args.Add("./"+Path.GetFileName(cookie));
            Runtime.Run(Path.Combine(Environment.SystemDirectory,"tar.exe"),args.ToArray());
        }
        // QEMU 的块设备选项使用双逗号表示文件名中的单个逗号。
        static string Drive(string path) { return "if=virtio,format=raw,file="+path.Replace(",",",,"); }

        static void Record(string line) {
            if (line==null) return;
            lock (LogLock) {
                try { File.AppendAllText(log,DateTime.Now.ToString("s")+" "+line+Environment.NewLine,Runtime.Utf8); }
                catch (IOException e) { Debug.WriteLine(e); }
            }
        }

        internal static string Start(string company) {
            company = company.Trim();
            if (company.Length==0 || company.Length>200) throw new ArgumentException("请输入飞连企业识别码。");
            if (vm!=null && !vm.HasExited) {
                if (active!=company) throw new InvalidOperationException("请先停止当前企业的飞连，再切换企业。");
                return "飞连已在运行。";
            }
            Stop();
            EnsurePort(1080); EnsurePort(18080);
            string dir = Folder(company);
            Directory.CreateDirectory(dir);
            string disk = Path.Combine(dir,"portable.ext4"), seed = Path.Combine(dir,"bootstrap.tar");
            PrepareDisk(disk);
            PrepareSeed(dir,company,seed);
            active = company; booted = false;
            log = Path.Combine(dir,"vm.log");
            try {
                Runtime.Write(log,"");
                job = new VmJob();
                string pipe = "Wayloom-serial-"+Guid.NewGuid().ToString("N");
                vm = Runtime.Spawn(Path.Combine(Bundle,"qemu-system-x86_64.exe"),new[]{
                    "-nodefaults","-no-user-config","-display","none","-monitor","none","-serial","pipe:"+pipe,"-no-reboot",
                    "-machine","pc","-accel","tcg","-cpu","max","-smp","2","-m","384M","-L",Path.Combine(Bundle,"bios"),
                    "-kernel",Path.Combine(Bundle,"vmlinuz"),"-initrd",Path.Combine(Bundle,"initramfs.gz"),
                    "-append","console=ttyS0,115200 earlyprintk=serial,ttyS0,115200 loglevel=5 panic=1 rdinit=/init",
                    "-drive",Drive(disk),"-drive",Drive(seed)+",readonly=on",
                    "-netdev","user,id=net,ipv6=off,hostfwd=tcp:127.0.0.1:1080-:1080,hostfwd=tcp:127.0.0.1:18080-:18080",
                    "-device","virtio-net-pci,netdev=net,romfile="});
                job.Attach(vm);
                vm.OutputDataReceived += (s,e)=>Record(e.Data);
                vm.ErrorDataReceived += (s,e)=>Record(e.Data);
                vm.BeginOutputReadLine(); vm.BeginErrorReadLine();
                serial=new NamedPipeClientStream(".",pipe,PipeDirection.InOut,PipeOptions.Asynchronous);
                var opening=Stopwatch.StartNew();
                while (!serial.IsConnected) {
                    if (vm.HasExited) { vm.WaitForExit(); throw new IOException(String.Format("飞连运行环境启动失败（0x{0:X8}）。日志 {1}",vm.ExitCode,log)); }
                    try { serial.Connect(250); }
                    catch (TimeoutException) {
                        if (opening.Elapsed.TotalSeconds>=15) throw new TimeoutException("飞连运行环境未能打开控制串口。日志 "+log);
                    }
                }
                uint server;
                if (!GetNamedPipeServerProcessId(serial.SafePipeHandle,out server) || server!=(uint)vm.Id)
                    throw new IOException("无法确认飞连虚拟机的串口连接。");
                var channel=serial;
                reader=Task.Run(()=>{
                    try {
                        using(var lines=new StreamReader(channel,Runtime.Utf8,false,4096,true)) {
                            string line;
                            while((line=lines.ReadLine())!=null) {
                                if(line.EndsWith("Wayloom guest: initialized") || line.EndsWith("Wayloom guest: resumed")) booted=true;
                                Record(line);
                            }
                        }
                    } catch(IOException e) { Record(e.Message); }
                });
                var elapsed = Stopwatch.StartNew();
                while (elapsed.Elapsed.TotalSeconds<120) {
                    if (vm.HasExited) { vm.WaitForExit(); throw new IOException("飞连运行环境已退出。日志 "+log); }
                    if (booted) {
                        try {
                            string state = ReadState();
                            Runtime.Write(Selection,company);
                            return "飞连运行环境已启动，授权状态 "+state+"。";
                        } catch (WebException) { }
                    }
                    Thread.Sleep(200);
                }
                throw new TimeoutException("飞连在两分钟内未能启动。日志 "+log);
            } catch {
                try { Stop(); } catch (Exception cleanup) { Record(cleanup.Message); }
                throw;
            }
        }
        static string ReadState() {
            string state=Runtime.Get(Auth+"auth-status").Trim();
            if (state!="pending" && state!="connecting" && state!="ready" && state!="failed")
                throw new InvalidDataException("飞连授权服务返回了未知状态。");
            return state;
        }
        internal static string Status() {
            if (vm==null) return "stopped";
            if (vm.HasExited) { Stop(); throw new IOException("飞连运行环境已退出。日志 "+log); }
            return ReadState();
        }
        internal static void Stop() {
            bool forced=false;
            try {
                if (vm!=null && !vm.HasExited) {
                    if (serial!=null && serial.IsConnected) {
                        try {
                            byte[] command=Encoding.ASCII.GetBytes("poweroff\n");
                            serial.Write(command,0,command.Length); serial.Flush();
                        } catch (IOException e) { Record(e.Message); }
                    }
                    if (!vm.WaitForExit(booted?15000:1500)) { forced=true; vm.Kill(); }
                }
            } finally {
                if (job!=null) { job.Dispose(); job=null; }
                if (vm!=null) {
                    try { vm.WaitForExit(); } finally { vm.Dispose(); vm=null; }
                }
                if (reader!=null) { reader.Wait(3000); reader=null; }
                if (serial!=null) { serial.Dispose(); serial=null; }
                if (active!=null) { File.Delete(Path.Combine(Folder(active),"bootstrap.tar")); active=null; }
            }
            if (forced) throw new IOException("飞连未能及时关闭，已结束本次虚拟机。日志 "+log);
        }
        internal static void Authorize() {
            if (Status()!="pending") throw new InvalidOperationException("当前没有待完成的飞连授权。");
            Process.Start(new ProcessStartInfo(Auth){UseShellExecute=true});
        }
    }
}
