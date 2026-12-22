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
        static readonly string Root = Path.Combine(Runtime.Root, "corplink");
        static readonly string Selection = Path.Combine(Root, "state", "company.txt");
        static readonly string Bundle = Path.Combine(Runtime.Base, "corplink-vm");
        static readonly string Auth = "http://127.0.0.1:18080/";
        static readonly object LogLock = new object();
        static Process vm;
        static FileStream owner;
        static VmJob job;
        static NamedPipeClientStream serial;
        static Task reader;
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool GetNamedPipeServerProcessId(Microsoft.Win32.SafeHandles.SafePipeHandle pipe,out uint pid);
        static string active, log;
        static volatile bool booted;
        internal static bool Started { get { return vm != null; } }
        internal static bool VmRunning { get { return vm != null && !vm.HasExited; } }
        internal static string Company { get { return File.Exists(Selection) ? File.ReadAllText(Selection) : ""; } }

        static string Folder(string company) {
            using (var sha = SHA256.Create()) {
                string hash = BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(company))).Replace("-","").ToLowerInvariant();
                return Path.Combine(Root, "data", hash);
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
                    var chunk=new byte[81920];
                    int count;
                    while((count=input.Read(chunk,0,chunk.Length))>0) {
                        DesktopSession.CheckCancellation();
                        output.Write(chunk,0,count);
                    }
                    output.Flush(true);
                }
                File.Move(tmp,disk);
            } finally { File.Delete(tmp); }
        }
        static string Seed(string company) { return Path.Combine(Runtime.Temp,Path.GetFileName(Folder(company))+"-bootstrap.tar"); }
        static string CredentialFile(string company) { return Path.Combine(Root,"state","companies",Path.GetFileName(Folder(company)),"login.dpapi"); }
        internal static bool HasPassword(string company) { return company!="" && File.Exists(CredentialFile(company)); }

        // 凭据只由当前 Windows 用户解密。传入来宾时仅使用已核对进程身份的串口。
        static string PasswordRecord(string company,string account,string password) {
            if(account=="" && password=="") {
                if(!HasPassword(company)) throw new ArgumentException("请填写本企业的账号和密码。");
                var encrypted=Convert.FromBase64String(File.ReadAllText(CredentialFile(company)));
                return Runtime.Utf8.GetString(ProtectedData.Unprotect(encrypted,Runtime.Utf8.GetBytes(company),DataProtectionScope.CurrentUser));
            }
            if(account=="" || password=="") throw new ArgumentException("请同时填写飞连账号和密码。");
            return Runtime.Json.Serialize(new Dictionary<string,string>{
                {"company",company},{"username",account},{"password",password},{"id",Guid.NewGuid().ToString("D")}
            });
        }
        static void SaveLogin(string company,string record) {
            string previous=Company;
            if(record==null) {
                try { File.Delete(CredentialFile(company)); }
                // 首次用单点登录的企业还没有凭据目录，清除操作已满足。
                catch(DirectoryNotFoundException) { }
            }
            else {
                byte[] encrypted=ProtectedData.Protect(Runtime.Utf8.GetBytes(record),Runtime.Utf8.GetBytes(company),DataProtectionScope.CurrentUser);
                Directory.CreateDirectory(Path.GetDirectoryName(CredentialFile(company)));
                Runtime.Write(CredentialFile(company),Convert.ToBase64String(encrypted));
            }
            if(previous!="" && previous!=company && HasPassword(previous)) File.Delete(CredentialFile(previous));
            using(Runtime.ProfileLock()) {
                Runtime.Write(Selection,company);
                Runtime.SyncCompanyProbe();
            }
        }

        static void PrepareSeed(string dir,string company,string seed,string loginId) {
            string config = Path.Combine(dir,"config.json");
            if (!File.Exists(config)) {
                var data = Runtime.Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(Path.Combine(Runtime.Base,"corplink.example.json")));
                data["company_name"] = company;
                Runtime.Write(config,Runtime.Json.Serialize(data));
            }
            var previous=Runtime.Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(config));
            if(!previous.ContainsKey("company_name") || !Object.Equals(previous["company_name"],company))
                throw new InvalidDataException("飞连配置不属于当前企业。");
            var fresh=Runtime.Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(Path.Combine(Runtime.Base,"corplink.example.json")));
            fresh["company_name"]=company;
            // 登录方式或账号变化时只继承本企业的网络设置，设备身份和会话由新账号重新建立。
            foreach(string key in new[]{"interface_name","device_name","socks5_listen","socks5_username","socks5_password",
                "route_mode","force_protocol","vpn_server_name","vpn_select_strategy","vpn_additional_routes",
                "vpn_additional_domains","vpn_allowed_routes","vpn_disallowed_routes","server","directory_gateway_tls"}) {
                object val;
                if(previous.TryGetValue(key,out val) && val!=null) fresh[key]=val;
            }
            if(loginId!="tps") fresh["wayloom_password_id"]=loginId;
            string tmp=Path.Combine(Runtime.Temp,"seed-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tmp);
            try {
                File.WriteAllText(Path.Combine(tmp,"fresh.json"),Runtime.Json.Serialize(fresh),Runtime.Utf8);
                File.WriteAllText(Path.Combine(tmp,"login-id"),loginId,Runtime.Utf8);
                var args=new List<string>{"-cf",seed,"-C",tmp,"fresh.json","login-id","-C",dir};
                if(loginId=="tps" && !previous.ContainsKey("wayloom_password_id")) {
                    args.Add("config.json");
                    foreach(string cookie in Directory.GetFiles(dir,"*_cookies.json")) args.Add("./"+Path.GetFileName(cookie));
                }
                if(File.Exists(Path.Combine(dir,"control-ca.pem"))) args.Add("control-ca.pem");
                Runtime.Run(Path.Combine(Environment.SystemDirectory,"tar.exe"),args.ToArray());
            } finally { Directory.Delete(tmp,true); }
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

        internal static string Start(string company,bool usePassword=false,string account="",string password="") {
            return Connect(company,usePassword,account,password,false);
        }
        internal static string Connect(string company,bool usePassword,string account,string password,bool reconfigure) {
            company = company.Trim();
            if (company.Length==0 || company.Length>200) throw new ArgumentException("请输入飞连企业识别码。");
            if (!reconfigure && VmRunning) {
                if (active!=company || HasPassword(company)!=usePassword || account!="" || password!="")
                    throw new InvalidOperationException("请先停止当前飞连，再切换企业或登录方式。");
                return "飞连已在运行。";
            }
            string record=usePassword ? PasswordRecord(company,account.Trim(),password) : null;
            Stop();
            EnsurePort(1080); EnsurePort(18080);
            string dir = Folder(company);
            Directory.CreateDirectory(dir);
            string hash = Path.GetFileName(dir);
            string disks = Directory.CreateDirectory(Path.Combine(Runtime.Root,"docker","qemu",hash)).FullName;
            string logs = Directory.CreateDirectory(Path.Combine(Root,"cache",hash)).FullName;
            string disk = Path.Combine(disks,"portable.ext4"), seed = Seed(company);
            owner=File.Open(Path.Combine(Root,"state","vm.lock"),FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None);
            try {
                active=company; booted=false; log=Path.Combine(logs,"vm.log");
                string loginId=record==null ? "tps" : Runtime.Json.Deserialize<Dictionary<string,string>>(record)["id"];
                DesktopSession.Phase("正在准备飞连虚拟磁盘");
                PrepareDisk(disk);
                PrepareSeed(dir,company,seed,loginId);
                DesktopSession.Phase("正在启动飞连虚拟机");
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
                    DesktopSession.CheckCancellation();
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
                var loginReady=new TaskCompletionSource<bool>();
                reader=Task.Run(()=>{
                    try {
                        using(var lines=new StreamReader(channel,Runtime.Utf8,false,4096,true)) {
                            string line;
                            while((line=lines.ReadLine())!=null) {
                                if(line=="Wayloom guest: waiting for login") loginReady.TrySetResult(true);
                                if(line.EndsWith("Wayloom guest: initialized") || line.EndsWith("Wayloom guest: resumed")) booted=true;
                                Record(line);
                            }
                        }
                    } catch(IOException e) { Record(e.Message); }
                });
                var elapsed = Stopwatch.StartNew();
                bool sent=false;
                DesktopSession.Phase("等待飞连授权服务就绪");
                while (elapsed.Elapsed.TotalSeconds<120) {
                    DesktopSession.CheckCancellation();
                    if (vm.HasExited) { vm.WaitForExit(); throw new IOException("飞连运行环境已退出。日志 "+log); }
                    if(record!=null && !sent && loginReady.Task.IsCompleted) {
                        byte[] data=Encoding.ASCII.GetBytes(Convert.ToBase64String(Runtime.Utf8.GetBytes(record))+"\n");
                        channel.Write(data,0,data.Length); channel.Flush(); sent=true;
                    }
                    if (booted) {
                        try {
                            string state = ReadState();
                            SaveLogin(company,record);
                            return "飞连运行环境已启动，授权状态 "+state+"。";
                        } catch (WebException) { }
                    }
                    Thread.Sleep(200);
                }
                throw new TimeoutException("飞连在两分钟内未能启动。日志 "+log);
            } catch(OperationCanceledException) {
                ForceStop();
                throw;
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
        internal static void ForceStop() {
            if(job!=null) { job.Dispose(); job=null; }
            Stop();
        }
        internal static void Stop() {
            bool forced=false;
            try {
                if (VmRunning) {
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
                try {
                    if (active!=null) { File.Delete(Seed(active)); active=null; }
                } finally { if(owner!=null) { owner.Dispose(); owner=null; } }
            }
            if (forced) throw new IOException("飞连未能及时关闭，已结束本次虚拟机。日志 "+log);
        }
        internal static void Authorize() {
            if (Status()!="pending") throw new InvalidOperationException("当前没有待完成的飞连授权。");
            Process.Start(new ProcessStartInfo(Auth){UseShellExecute=true});
        }
    }
}
