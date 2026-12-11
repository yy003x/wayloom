using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace Wayloom {
    internal sealed class Runtime {
        internal static readonly string Base = AppDomain.CurrentDomain.BaseDirectory;
        internal static readonly string Data = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"Wayloom");
        internal static readonly string Profile = Path.Combine(Data,"profile.json");
        internal static JavaScriptSerializer Json { get { return new JavaScriptSerializer { MaxJsonLength=8*1024*1024 }; } }
        internal static readonly UTF8Encoding Utf8 = new UTF8Encoding(false);
        internal static readonly string Helper = Path.Combine(Base,"wayloom-cli.exe");
        internal static readonly string Kernel = Path.Combine(Base,"sing-box.exe");
        Process host, guard;
        int apiPort;
        string token;
        internal bool Running { get { return host!=null && !host.HasExited; } }
        internal static void Write(string path,string text) {
            string tmp = path+"."+Guid.NewGuid().ToString("N");
            try {
                File.WriteAllText(tmp,text,Utf8);
                if (File.Exists(path)) File.Replace(tmp,path,null); else File.Move(tmp,path);
            } finally { if (File.Exists(tmp)) File.Delete(tmp); }
        }
        internal static void Init() {
            Directory.CreateDirectory(Data);
            if (File.Exists(Profile)) return;
            string tmp = Profile+"."+Guid.NewGuid().ToString("N");
            try {
                File.Copy(Path.Combine(Base,"profile.default.json"),tmp);
                // 同一账号的其他会话也可能在此时创建配置，保留先写入的文件。
                try { File.Move(tmp,Profile); }
                catch (IOException) { if (!File.Exists(Profile)) throw; }
            } finally { File.Delete(tmp); }
        }
        // ProcessStartInfo 在 .NET Framework 中接收单个命令行，按 Windows argv 规则转义每个参数。
        private static string Quote(string value) {
            var s=new StringBuilder("\""); int slashes=0;
            foreach (char c in value) {
                if (c=='\\') { slashes++; continue; }
                if (c=='"') { s.Append('\\',2*slashes+1); s.Append(c); }
                else { s.Append('\\',slashes); s.Append(c); }
                slashes=0;
            }
            return s.Append('\\',2*slashes).Append('"').ToString();
        }
        internal static Process Spawn(string exe,string[] args, IDictionary<string,string> env=null) {
            var info=new ProcessStartInfo(exe,String.Join(" ",args.Select(Quote))) {
                UseShellExecute=false, CreateNoWindow=true, WorkingDirectory=Data,
                RedirectStandardInput=true, RedirectStandardOutput=true, RedirectStandardError=true,
                StandardOutputEncoding=Utf8, StandardErrorEncoding=Utf8
            };
            if (env!=null) foreach (var kv in env) info.EnvironmentVariables[kv.Key]=kv.Value;
            return Process.Start(info);
        }
        internal static string Run(string exe,string[] args,string input=null,IDictionary<string,string> env=null,int timeout=90000) {
            using (var p=Spawn(exe,args,env)) {
                var output=p.StandardOutput.ReadToEndAsync(); var error=p.StandardError.ReadToEndAsync();
                if (input!=null) {
                    byte[] bytes=Utf8.GetBytes(input);
                    p.StandardInput.BaseStream.Write(bytes,0,bytes.Length);
                }
                p.StandardInput.Close();
                if (!p.WaitForExit(timeout)) { p.Kill(); throw new TimeoutException(Path.GetFileName(exe)+" 操作超时"); }
                string detail=error.GetAwaiter().GetResult().Trim();
                string result=output.GetAwaiter().GetResult().Trim();
                if (p.ExitCode!=0) throw new InvalidOperationException(detail.Length>0 ? detail : Path.GetFileName(exe)+" 退出码 "+p.ExitCode);
                return result;
            }
        }
        internal static string Curl { get { return Path.Combine(Environment.SystemDirectory,"curl.exe"); } }
        internal static string Get(string url,string secret=null) {
            var req=(HttpWebRequest)WebRequest.Create(url);
            req.Proxy=null; req.Timeout=1500; req.ReadWriteTimeout=1500; req.AllowAutoRedirect=false;
            if (secret!=null) req.Headers["Authorization"]="Bearer "+secret;
            using (var resp=req.GetResponse()) using (var sr=new StreamReader(resp.GetResponseStream())) return sr.ReadToEnd();
        }
        static string Loopback() {
            return NetworkInterface.GetAllNetworkInterfaces().First(x=>x.NetworkInterfaceType==NetworkInterfaceType.Loopback).Name;
        }
        static bool HasIPv6() {
            return NetworkInterface.GetAllNetworkInterfaces().Any(n=>n.OperationalStatus==OperationalStatus.Up &&
                (n.NetworkInterfaceType==NetworkInterfaceType.Ethernet || n.NetworkInterfaceType==NetworkInterfaceType.Wireless80211) &&
                n.GetIPProperties().UnicastAddresses.Any(a=>a.Address.AddressFamily==AddressFamily.InterNetworkV6 && !a.Address.IsIPv6LinkLocal));
        }
        static void Render(string profile,string runtime,string secret) {
            Run(Helper,new[]{"render",profile,runtime,HasIPv6()?"true":"false",Loopback()},secret);
            Run(Kernel,new[]{"check","-c",runtime});
        }
        internal void Save(string text) {
            if (Running) throw new InvalidOperationException("请先停止本地代理，再保存配置。");
            string candidate=Path.Combine(Data,"candidate.json"), check=Path.Combine(Data,"check.json");
            try {
                Write(candidate,text); Render(candidate,check,Guid.NewGuid().ToString("N"));
                File.Replace(candidate,Profile,null);
            } finally { File.Delete(candidate); File.Delete(check); }
        }
        internal string Import(string content,string url,bool refresh) {
            string target=Path.Combine(Data,"import.json");
            var request=new Dictionary<string,object> { {"data",content},{"url",url},{"refresh",refresh} };
            if (refresh) {
                var saved=Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(Profile));
                var sub=(Dictionary<string,object>)saved["subscription"]; request.Add("source_id",sub["id"]);
            }
            try { Run(Helper,new[]{"import",Profile,target},Json.Serialize(request)); return File.ReadAllText(target); }
            finally { File.Delete(target); }
        }
        internal void Start() {
            if (Running) return;
            Stop();
            var p=Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(Profile));
            bool tun=Convert.ToBoolean(p["tun"]);
            if (tun && !new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator))
                throw new InvalidOperationException("TUN 需要管理员权限。请退出 Wayloom，再右键 Wayloom.exe 选择“以管理员身份运行”。");
            string runtime=Path.Combine(Data,"runtime.json");
            token=Guid.NewGuid().ToString("N");
            Render(Profile,runtime,token);
            apiPort=Convert.ToInt32(p["api_port"]);
            try {
                host=Spawn(Helper,new[]{"host",runtime});
                var limit=Stopwatch.StartNew();
                while (true) {
                    if (host.HasExited) throw new InvalidOperationException("内核启动失败，请查看运行日志。 "+host.StandardError.ReadToEnd());
                    try { Get("http://127.0.0.1:"+apiPort+"/version",token); break; }
                    catch (WebException) { if (limit.Elapsed.TotalSeconds>40) throw; Thread.Sleep(200); }
                }
                object checks;
                if (tun && p.TryGetValue("tun_checks",out checks)) {
                    var cfg=(Dictionary<string,object>)checks;
                    object required;
                    if (cfg.TryGetValue("required",out required)) foreach(string name in (System.Collections.IEnumerable)required) {
                        if (name!="public" && p.ContainsKey("mode") && (string)p["mode"]!="rule") continue;
                        Probe((string)cfg[name+"_url"],false);
                    }
                }
                if (Convert.ToBoolean(p["system_proxy"])) {
                    guard=Spawn(System.Windows.Forms.Application.ExecutablePath,new[]{"--proxy-guard",p["mixed_port"].ToString()});
                    if (guard.StandardOutput.ReadLine()!="READY") throw new InvalidOperationException("系统代理启动失败。 "+guard.StandardError.ReadToEnd());
                }
            } catch { Stop(); throw; }
        }
        internal static string Probe(string url,bool company) {
            Uri u;
            if (!Uri.TryCreate(url,UriKind.Absolute,out u) || (u.Scheme!="http" && u.Scheme!="https") || u.UserInfo!="")
                throw new ArgumentException("请输入不含账号密码的内网站点 HTTP(S) 网址。");
            var args=new List<string> {"-q","--silent","--show-error","--head","--output","NUL","--write-out","%{http_code}","--max-time","15"};
            if(company) args.AddRange(new[]{"--noproxy","","--proxy","socks5h://127.0.0.1:1080"});
            else args.AddRange(new[]{"--noproxy","*"});
            args.AddRange(new[]{"--",url});
            string status=Run(Curl,args.ToArray());
            int code;
            if(!Int32.TryParse(status,out code) || code<200 || code>=400) throw new IOException("探测返回 HTTP "+status);
            return "HTTP "+status;
        }
        internal string Connections() { return Get("http://127.0.0.1:"+apiPort+"/connections",token); }
        internal string Check(string url) {
            var p=Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(Profile));
            if(Convert.ToBoolean(p["tun"]) && !NetworkInterface.GetAllNetworkInterfaces().Any(n=>n.Name=="Wayloom" && n.OperationalStatus==OperationalStatus.Up))
                throw new IOException("Windows 未报告活动的 Wayloom TUN 网卡。");
            string port=p["mixed_port"].ToString();
            if(Convert.ToBoolean(p["system_proxy"])) ProxySettings.Verify(port);
            string code=Run(Curl,new[]{"-q","--silent","--show-error","--head","--output","NUL","--write-out","%{http_code}",
                "--max-time","20","--noproxy","","--proxy","socks5h://127.0.0.1:"+port,"--",url});
            int status;
            if(!Int32.TryParse(code,out status) || status<200 || status>=400) throw new IOException("代理请求返回 HTTP "+code);
            if(Convert.ToBoolean(p["tun"])) Probe(url,false);
            return "HTTP "+code;
        }
        private static void Close(ref Process child) {
            if(child==null) return;
            if(!child.HasExited) {
                child.StandardInput.Close();
                if(!child.WaitForExit(12000)) throw new TimeoutException("等待后台释放网络设置超时。");
            }
            int code=child.ExitCode;
            string err=child.StandardError.ReadToEnd().Trim();
            child.Dispose(); child=null;
            if(code!=0) throw new IOException(err.Length==0?"后台异常退出 "+code:err);
        }
        internal void Stop() {
            try { Close(ref guard); } finally { Close(ref host); }
        }
        internal void CheckExit() {
            if ((host!=null && host.HasExited) || (guard!=null && guard.HasExited)) Stop();
        }
    }
}
