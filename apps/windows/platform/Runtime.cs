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
        internal static readonly string Root = Path.Combine(Environment.GetEnvironmentVariable("USERPROFILE"),".wayloom");
        internal static readonly string Data = Path.Combine(Root,"config");
        internal static readonly string RunDirectory = Path.Combine(Root,"run");
        internal static readonly string Service = Path.Combine(RunDirectory,"service");
        internal static readonly string KernelDirectory = Path.Combine(RunDirectory,"sing-box");
        internal static string Temp { get { return Directory.CreateDirectory(Path.Combine(RunDirectory,"work")).FullName; } }
        internal static readonly string Profile = Path.Combine(Data,"profile.json");
        internal static readonly string CorpRules = Path.Combine(Data,"corplink-rules.json");
        internal static JavaScriptSerializer Json { get { return new JavaScriptSerializer { MaxJsonLength=42*1024*1024 }; } }
        internal static readonly UTF8Encoding Utf8 = new UTF8Encoding(false);
        internal static readonly string Helper = Path.Combine(Base,"wayloom-cli.exe");
        internal static readonly string Kernel = Path.Combine(Base,"sing-box.exe");
        internal sealed class StopRequiredException : InvalidOperationException {
            internal StopRequiredException():base("请先停止本地代理，再保存配置。"){}
        }
        internal static readonly string Curl = Path.Combine(Environment.SystemDirectory,"curl.exe");
        Process host, guard;
        Dictionary<string,object> active;
        object activeDns;
        int apiPort;
        string token, activeKey;
        internal bool Running { get { return host!=null && !host.HasExited; } }
        internal static void Write(string path,string text) {
            string tmp = path+"."+Guid.NewGuid().ToString("N");
            try {
                File.WriteAllText(tmp,text,Utf8);
                if (File.Exists(path)) File.Replace(tmp,path,null); else File.Move(tmp,path);
            } finally { if (File.Exists(tmp)) File.Delete(tmp); }
        }
        internal static string CompanyProbeError { get; private set; }
        internal static string CompanyProbeUrl { get; private set; }
        // 调用者持有 ProfileLock。归档异常只禁用企业地址，允许桌面启动并打开修复界面。
        internal static void SyncCompanyProbe() {
            CompanyProbeUrl=null;
            try {
                if(CorpLink.Company!="") {
                    string result=Run(Helper,new[]{"sync-company-probe"},timeout:Timeout.Infinite,cancellable:false);
                    CompanyProbeUrl=Json.Deserialize<string>(result);
                }
                CompanyProbeError=null;
            } catch(Exception error) {
                CompanyProbeError="企业探测地址同步失败："+error.Message;
            }
        }
        internal void UpdateCompanyProbe() {
            if(active==null || !active.ContainsKey("tun_checks")) return;
            var checks=(Dictionary<string,object>)active["tun_checks"];
            if(CompanyProbeUrl==null) checks.Remove("company_url");
            else checks["company_url"]=CompanyProbeUrl;
        }
        internal static void Init(bool recoverProxy=false) {
            if(recoverProxy) ProxySettings.Recover();
            Run(Helper,new[]{"init-storage"},timeout: System.Threading.Timeout.Infinite);
            using(ProfileLock()) {
                Run(Helper,new[]{"init-system-rules"});
                SyncCompanyProbe();
            }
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
                UseShellExecute=false, CreateNoWindow=true, WorkingDirectory=Directory.CreateDirectory(RunDirectory).FullName,
                RedirectStandardInput=true, RedirectStandardOutput=true, RedirectStandardError=true,
                StandardOutputEncoding=Utf8, StandardErrorEncoding=Utf8
            };
            if (env!=null) foreach (var kv in env) info.EnvironmentVariables[kv.Key]=kv.Value;
            return Process.Start(info);
        }
        internal static string Run(string exe,string[] args,string input=null,IDictionary<string,string> env=null,int timeout=90000,bool cancellable=true) {
            using (var p=Spawn(exe,args,env)) {
                var output=p.StandardOutput.ReadToEndAsync(); var error=p.StandardError.ReadToEndAsync();
                if (input!=null) {
                    byte[] bytes=Utf8.GetBytes(input);
                    p.StandardInput.BaseStream.Write(bytes,0,bytes.Length);
                }
                p.StandardInput.Close();
                bool exited=cancellable ? DesktopSession.WaitForCommand(p,timeout) : p.WaitForExit(timeout);
                if (!exited) { p.Kill(); throw new TimeoutException(Path.GetFileName(exe)+" 操作超时"); }
                string detail=error.GetAwaiter().GetResult().Trim();
                string result=output.GetAwaiter().GetResult().Trim();
                if (p.ExitCode!=0) throw new InvalidOperationException(detail.Length>0 ? detail : Path.GetFileName(exe)+" 退出码 "+p.ExitCode);
                return result;
            }
        }
        internal static string Get(string url,string secret=null) {
            var req=(HttpWebRequest)WebRequest.Create(url);
            req.Proxy=null; req.Timeout=1500; req.ReadWriteTimeout=1500; req.AllowAutoRedirect=false;
            if (secret!=null) req.Headers["Authorization"]="Bearer "+secret;
            using (var resp=req.GetResponse()) using (var sr=new StreamReader(resp.GetResponseStream())) return sr.ReadToEnd();
        }
        internal static string Loopback() {
            return NetworkInterface.GetAllNetworkInterfaces().First(x=>x.NetworkInterfaceType==NetworkInterfaceType.Loopback).Name;
        }
        static bool HasIPv6() {
            return NetworkInterface.GetAllNetworkInterfaces().Any(n=>n.OperationalStatus==OperationalStatus.Up &&
                (n.NetworkInterfaceType==NetworkInterfaceType.Ethernet || n.NetworkInterfaceType==NetworkInterfaceType.Wireless80211) &&
                n.GetIPProperties().UnicastAddresses.Any(a=>a.Address.AddressFamily==AddressFamily.InterNetworkV6 && !a.Address.IsIPv6LinkLocal));
        }
        static string Render(string profile,string runtime,string secret,string rules=null,bool snapshot=false) {
            var args=new List<string>{snapshot?"render-session":"render",profile,runtime,HasIPv6()?"true":"false",Loopback()};
            if(rules!=null) args.Add(rules);
            string context=Run(Helper,args.ToArray(),secret);
            Run(Kernel,new[]{"check","-c",runtime});
            return context;
        }
        internal static FileStream ProfileLock() {
            return new FileStream(Path.Combine(Service,"profile.lock"),FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None);
        }
        internal static string ReadCorpRules() {
            using(ProfileLock()) return Run(Helper,new[]{"corp-rules-init"});
        }
        internal static void CheckProfile(string text) {
            string dir=Directory.CreateDirectory(Path.Combine(Temp,Guid.NewGuid().ToString("N"))).FullName;
            try {
                string candidate=Path.Combine(dir,"profile.json");
                Write(candidate,text);
                // 导入预览传入的是已展开的快照，校验过程中不再读取活动目录的清单。
                Render(candidate,Path.Combine(dir,"check.json"),Guid.NewGuid().ToString("N"));
            } finally { Directory.Delete(dir,true); }
        }
        static void ReplaceCorpFile(string before,string after) {
            Run(Helper,new[]{"replace-corp-file"},Json.Serialize(new[]{before,after}),
                timeout:Timeout.Infinite,cancellable:false);
        }
        internal string SaveCorpRules(string input) {
            using(ProfileLock()) {
                var files=new ProfileTransaction();
                string dir=Directory.CreateDirectory(Path.Combine(Temp,Guid.NewGuid().ToString("N"))).FullName;
                try {
                    string oldRules=Json.Deserialize<string>(Run(Helper,new[]{"corp-rules-prepare",Profile,dir},input));
                    string candidate=Path.Combine(dir,"profile.json"), rules=Path.Combine(dir,"corplink-rules.json");
                    Render(candidate,Path.Combine(dir,"check.json"),Guid.NewGuid().ToString("N"),rules);
                    string previous=Run(Helper,new[]{"complete-profile"});
                    string updated=File.ReadAllText(candidate);
                    string nextRules=File.ReadAllText(rules);
                    bool running=Running;
                    DesktopSession.CheckCancellation();
                    ReplaceCorpFile(oldRules,nextRules);
                    try {
                        if(updated!=previous) files.Save(updated);
                        if(running) StartLocked(true,true);
                    } catch(Exception failed) {
                        // 清单若已被外部修改仍需尝试恢复个人文件，不能用旧版本覆盖外部编辑。
                        var failures=new List<Exception>{failed};
                        try { ReplaceCorpFile(nextRules,oldRules); } catch(Exception e) { failures.Add(e); }
                        try { files.Rollback(); } catch(Exception e) { failures.Add(e); }
                        if(failures.Count>1) throw new AggregateException("应用失败，配置未完全还原",failures);
                        throw;
                    }
                    return running?"内网规则已应用":"内网规则已保存，启动后生效";
                } finally { Directory.Delete(dir,true); }
            }
        }
        internal string Save(string text,string baseline,string importBase=null) {
            using(ProfileLock()) {
                var files=new ProfileTransaction();
                if(importBase!=null) {
                    SaveLocked(files,Candidate("restore-import",Json.Serialize(new { @base=importBase,text=text })));
                } else {
                    SaveLocked(files,Candidate("edit",Json.Serialize(new { replace=new { @base=baseline,text=text } })));
                }
                return "配置已通过内核校验并保存";
            }
        }
        sealed class ProfileTransaction {
            readonly object previous=Json.DeserializeObject(Run(Helper,new[]{"profile-files"}));
            object saved;
            public void Save(string text) {
                // 文件发布及其回滚必须在配置锁内完成，即使此时托盘已退出。
                string result=Run(Helper,new[]{"commit-profile-files"},Json.Serialize(new object[]{previous,text}),
                    timeout:Timeout.Infinite,cancellable:false);
                saved=Json.DeserializeObject(result);
            }
            public void Rollback() {
                if(saved!=null) Run(Helper,new[]{"restore-profile-files"},Json.Serialize(new[]{saved,previous}),
                    timeout:Timeout.Infinite,cancellable:false);
            }
        }
        internal string ApplyDesktopImport(string request) {
            // 版本核对、内核校验和替换在同一锁内，防止其他会话覆盖已预览的配置。
            using(ProfileLock()) {
                object refresh;
                bool running=Running && Json.Deserialize<Dictionary<string,object>>(request).TryGetValue("refresh",out refresh)
                    && Object.Equals(refresh,true);
                SaveLocked(new ProfileTransaction(),Candidate("import",request),running);
                if(running) return "订阅已刷新并应用";
                return "配置已保存，启动后生效";
            }
        }
        internal string ApplyRoutingEdit(string request) {
            using(ProfileLock()) {
                bool running=Running;
                SaveLocked(new ProfileTransaction(),Candidate("edit",request),running);
                return running?"分流配置已应用":"分流配置已保存，启动后生效";
            }
        }
        void SaveLocked(ProfileTransaction files,string text,bool restart=false) {
            if (Running && !restart) throw new StopRequiredException();
            string candidate=Path.Combine(Temp,"candidate.json"), check=Path.Combine(Temp,"check.json");
            try {
                Write(candidate,text);
                Render(candidate,check,Guid.NewGuid().ToString("N"),CorpRules);
                files.Save(text);
                if(restart) {
                    try { StartLocked(true,true); }
                    catch(Exception failed) {
                        try { files.Rollback(); }
                        catch(Exception recovery) {
                            throw new AggregateException("应用失败，配置未完全还原",failed,recovery);
                        }
                        throw;
                    }
                }
            } finally { File.Delete(candidate); File.Delete(check); }
        }
        internal string Import(string content,string url,bool refresh,string sourceId=null) {
            var request=new Dictionary<string,object> { {"data",content},{"url",url},{"refresh",refresh} };
            if (refresh) request.Add("source_id",sourceId);
            return Candidate("import-draft",Json.Serialize(request));
        }
        internal void ApplyEdit(string operation,string request) {
            using(ProfileLock()) {
                var files=new ProfileTransaction();
                if (operation=="credential") {
                    files.Save(Candidate(operation,request));
                } else SaveLocked(files,Candidate(operation,request));
            }
        }
        static string Candidate(string operation,string request) {
            string target=Path.Combine(Temp,Guid.NewGuid().ToString("N")+".json");
            try { Run(Helper,new[]{operation,Profile,target},request); return File.ReadAllText(target); }
            finally { File.Delete(target); }
        }
        internal void Start(bool restart=false) {
            using(ProfileLock()) StartLocked(restart);
        }
        bool CanReuse(Dictionary<string,object> profile,string key) {
            if(!Running || active==null || activeKey!=key) return false;
            if(Convert.ToBoolean(profile["tun"]) && ActiveTunInterface()==null) return false;
            if(Convert.ToBoolean(profile["system_proxy"])) {
                if(guard==null || guard.HasExited) return false;
                ProxySettings.Verify(profile["mixed_port"].ToString());
            }
            try {
                var response=Json.Deserialize<Dictionary<string,object>>(Get("http://127.0.0.1:"+apiPort+"/version",token));
                object version;
                return response!=null && response.TryGetValue("version",out version) && !String.IsNullOrEmpty(version as string);
            }
            catch(WebException) { return false; }
        }
        void StartLocked(bool restart,bool allowReuse=false) {
            DesktopSession.Phase("正在检查代理配置");
            if (Running && !restart) return;
            string runtime=Path.Combine(Service,"runtime.json");
            string candidate=Path.Combine(Service,"runtime-"+Guid.NewGuid().ToString("N")+".json");
            string nextToken=Guid.NewGuid().ToString("N");
            try {
                // 新配置通过真实内核校验后才释放旧服务。恢复时使用原内核快照和原令牌。
                var context=Json.Deserialize<Dictionary<string,object>>(Render(Profile,candidate,nextToken,snapshot:true));
                var p=(Dictionary<string,object>)context["profile"];
                string key=(string)context["key"];
                if (Convert.ToBoolean(p["tun"]) && !new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator))
                    throw new InvalidOperationException("TUN 需要管理员权限。请退出 Wayloom，再右键 Wayloom.exe 选择“以管理员身份运行”。");
                // 仅配置应用可复用内核。用户主动重启始终重新创建进程和控制会话。
                if(allowReuse && CanReuse(p,key)) {
                    DesktopSession.CheckCancellation();
                    active=p;
                    activeDns=context["dns"];
                    return;
                }
                var previous=Running ? active : null;
                string oldConfig=previous==null ? null : File.ReadAllText(runtime);
                string oldToken=token, oldKey=activeKey;
                try {
                    DesktopSession.CheckCancellation();
                    Stop();
                    if(File.Exists(runtime)) File.Replace(candidate,runtime,null); else File.Move(candidate,runtime);
                    Launch(p,runtime,nextToken);
                    activeKey=key;
                } catch(Exception failed) {
                    DesktopSession.CheckCancellation();
                    if(previous!=null && host==null && guard==null) {
                        try { Write(runtime,oldConfig); Launch(previous,runtime,oldToken); activeKey=oldKey; }
                        catch(Exception recovery) {
                            throw new IOException("新配置启动失败（"+failed.Message+"），恢复原配置也失败："+recovery.Message,recovery);
                        }
                        throw new IOException("新配置启动失败，已恢复原代理："+failed.Message,failed);
                    }
                    throw;
                }
            } finally { File.Delete(candidate); }
        }
        void Launch(Dictionary<string,object> p,string runtime,string secret) {
            bool tun=Convert.ToBoolean(p["tun"]);
            token=secret;
            apiPort=Convert.ToInt32(p["api_port"]);
            // Rust 决定何时达到就绪及何时回收，当前进程始终持有内核和守护句柄。
            using (var sequence=Spawn(Helper,new[]{"proxy-sequence"})) {
                var error=sequence.StandardError.ReadToEndAsync();
                try {
                    byte[] snapshot=Utf8.GetBytes(Json.Serialize(p)+"\n");
                    sequence.StandardInput.BaseStream.Write(snapshot,0,snapshot.Length);
                    sequence.StandardInput.BaseStream.Flush();
                    string line;
                    while ((line=DesktopSession.ReadCommandLine(sequence,90000))!=null) {
                        DesktopSession.CheckCancellation();
                        object result=null;
                        string detail=null;
                        try {
                            var step=Json.Deserialize<Dictionary<string,object>>(line);
                            switch((string)step["step"]) {
                                case "launch":
                                    DesktopSession.Phase(tun ? "正在启动 TUN 并等待网卡就绪" : "正在启动本地代理");
                                    host=Spawn(Helper,new[]{"host",runtime}); break;
                                case "probe":
                                    if(host==null || host.HasExited) throw new IOException("内核启动失败，请查看运行日志。");
                                    if(tun && ActiveTunInterface()==null) break;
                                    try { result=Json.DeserializeObject(Get("http://127.0.0.1:"+apiPort+"/version",token)); }
                                    catch(WebException) { }
                                    break;
                                case "activate":
                                    Activate(p,(System.Collections.IEnumerable)step["checks"]);
                                    activeDns=step["dns_upstream"];
                                    break;
                                case "rollback": Stop(); break;
                                default: throw new InvalidDataException("未知的启动步骤。");
                            }
                        } catch(Exception ex) { detail=ex.Message; }
                        byte[] reply=Utf8.GetBytes(Json.Serialize(new { result=result,error=detail })+"\n");
                        sequence.StandardInput.BaseStream.Write(reply,0,reply.Length);
                        sequence.StandardInput.BaseStream.Flush();
                    }
                    if(!DesktopSession.WaitForCommand(sequence,90000)) throw new TimeoutException("等待启动流程结束超时");
                    if(sequence.ExitCode!=0) throw new IOException(error.GetAwaiter().GetResult().Trim());
                    active=p;
                    sessionRevision=Guid.NewGuid().ToString("N");
                } catch {
                    try { sequence.StandardInput.Close(); if(!sequence.HasExited) sequence.Kill(); } finally { Stop(); }
                    throw;
                }
            }
        }
        void Activate(Dictionary<string,object> p,System.Collections.IEnumerable checks) {
                foreach(string url in checks) Probe(url,false);
                if (Convert.ToBoolean(p["system_proxy"])) {
                    guard=Spawn(System.Windows.Forms.Application.ExecutablePath,new[]{"--proxy-guard",p["mixed_port"].ToString()});
                    if (DesktopSession.ReadCommandLine(guard,15000)!="READY")
                        throw new InvalidOperationException("系统代理启动失败。 "+(guard.HasExited?guard.StandardError.ReadToEnd():"守护程序未就绪"));
                }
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
        internal object SelectionContext() {
            if(!Running || active==null)throw new IOException("本地代理已停止");
            return new { profile=active,proxies=Json.DeserializeObject(Selection()),revision=sessionRevision };
        }
        string sessionRevision;
        internal string Selection() { if(!Running) throw new IOException("本地代理已停止"); return Get("http://127.0.0.1:"+apiPort+"/proxies",token); }
        static NetworkInterface ActiveTunInterface() {
            return NetworkInterface.GetAllNetworkInterfaces().FirstOrDefault(n=>n.Name=="Wayloom" && n.OperationalStatus==OperationalStatus.Up);
        }
        internal object Status() {
            bool running=Running;
            object version=null, proxy=false;
            string detail=null;
            if(running) {
                try { version=Json.Deserialize<Dictionary<string,object>>(Get("http://127.0.0.1:"+apiPort+"/version",token))["version"]; }
                catch(WebException error) { detail=error.Message; }
                if(guard!=null && active!=null) {
                    try { ProxySettings.Verify(active["mixed_port"].ToString()); proxy=true; }
                    catch(Exception error) { proxy=null; detail=error.Message; }
                }
            }
            var adapter=running?ActiveTunInterface():null;
            bool tun=adapter!=null;
            bool? tunIPv6=null;
            string tunError=running && active!=null && Convert.ToBoolean(active["tun"]) && !tun?"Windows 未报告活动的 Wayloom TUN 网卡。":null;
            if(tun) {
                try { tunIPv6=adapter.GetIPProperties().UnicastAddresses.Any(a=>a.Address.AddressFamily==AddressFamily.InterNetworkV6 && !a.Address.IsIPv6LinkLocal); }
                catch(NetworkInformationException error) { tunError="无法读取 TUN 网卡地址。 "+error.Message; }
            }
            return new { state=!running?"stopped":(version==null || detail!=null || tunError!=null)?"unhealthy":(tun || Object.Equals(proxy,true))?"running":"local_only",
                ready=version!=null,version=version,tun=tun,tun_ipv6=tunIPv6,dns_upstream=running?activeDns:null,tun_error=tunError,system_proxy=proxy,system_proxy_error=detail,
                mixed_port=running && active!=null?active["mixed_port"]:null,
                tun_checks=running && active!=null && active.ContainsKey("tun_checks")?active["tun_checks"]:null,
                mode=running && active!=null?(active.ContainsKey("mode")?active["mode"]:"rule"):null };
        }
        internal string Connections() { return Get("http://127.0.0.1:"+apiPort+"/connections",token); }
        internal string Check(string url) {
            var p=Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(Profile));
            if(Convert.ToBoolean(p["tun"]) && ActiveTunInterface()==null)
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
        private static void Close(ref Process child,bool proxyGuard=false) {
            if(child==null) return;
            if(!child.HasExited) {
                child.StandardInput.Close();
                if(!child.WaitForExit(12000)) {
                    child.Kill();
                    if(!child.WaitForExit(3000)) throw new TimeoutException("等待后台退出超时。");
                }
            }
            int code=child.ExitCode;
            string err=child.StandardError.ReadToEnd().Trim();
            child.Dispose(); child=null;
            if(proxyGuard) ProxySettings.Recover();
            if(code!=0) throw new IOException(err.Length==0?"后台异常退出 "+code:err);
        }
        internal void Stop() {
            try { Close(ref guard,true); } finally { Close(ref host); active=null; activeDns=null; activeKey=null; }
        }
        internal void CheckExit() {
            if ((host!=null && host.HasExited) || (guard!=null && guard.HasExited)) Stop();
        }
    }
}
