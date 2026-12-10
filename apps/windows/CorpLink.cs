using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Threading;

namespace Wayloom {
    internal static class CorpLink {
        static readonly string Root=Path.Combine(Runtime.Data,"corplink");
        static readonly string Selection=Path.Combine(Root,"company.txt");
        static readonly string PendingPasswords=Path.Combine(Root,"pending-passwords");
        const string Image="wayloom/corplink:1.0.1-amd64";
        static string Project { get { return "wayloom-"+Hash(WindowsIdentity.GetCurrent().User.Value).Substring(0,16); } }
        static string Hash(string text) {
            using(var sha=SHA256.Create()) return BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(text))).Replace("-","").ToLowerInvariant();
        }
        internal static string Company { get { return File.Exists(Selection)?File.ReadAllText(Selection):""; } }
        static string Folder(string company) { return Path.Combine(Root,Hash(company)); }
        static string ContextDocker(string[] args,IDictionary<string,string> env=null,int timeout=90000,string input=null) {
            string cli=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                "Docker","Docker","resources","bin","docker.exe");
            if(!File.Exists(cli)) throw new FileNotFoundException("飞连需要 Docker Desktop。请安装并启动 WSL 2 Linux 容器引擎。",cli);
            var command=new List<string>{"--context","desktop-linux"}; command.AddRange(args);
            return Runtime.Run(cli,command.ToArray(),input,env,timeout);
        }
        static string ConfigPath(string company) { return Path.Combine(Folder(company),"config.json"); }
        static Dictionary<string,object> Config(string file) {
            return Runtime.Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(file));
        }
        internal static string PasswordId(string company) {
            if(company=="") return "";
            object value; Guid id;
            Dictionary<string,object> config;
            try { config=Config(ConfigPath(company)); }
            catch(FileNotFoundException) { return ""; }
            catch(DirectoryNotFoundException) { return ""; }
            if(config==null || !config.TryGetValue("company_name",out value) || (value as string)!=company)
                throw new InvalidDataException("飞连企业配置无效。");
            if(!config.TryGetValue("wayloom_password_id",out value)) return "";
            if(!Guid.TryParseExact(value as string,"D",out id)) throw new InvalidDataException("飞连凭据编号无效。");
            return (string)value;
        }
        static string Volume(string id) { return Project+"-login-"+id; }
        static string Compose(string company,string passwordId,params string[] args) {
            var command=new List<string>{"compose","--project-name",Project,"-f",Path.Combine(Runtime.Base,"compose.yaml"),
                "-f",Path.Combine(Runtime.Base,"compose.windows.yaml")};
            var env=new Dictionary<string,string> { {"CORPLINK_DATA_DIR",Folder(company)},
                {"WAYLOOM_CORPLINK_CONTAINER",Project+"-corplink"}, {"CORPLINK_PROBES",""} };
            if(passwordId!="") {
                command.AddRange(new[]{"-f",Path.Combine(Runtime.Base,"compose.windows.password.yaml")});
                env["CORPLINK_PASSWORD_ID"]=passwordId; env["WAYLOOM_LOGIN_VOLUME"]=Volume(passwordId);
            }
            command.AddRange(args);
            return ContextDocker(command.ToArray(),env);
        }
        static string EnsureEngine() {
            string[] info={"info","--format","{{.OSType}}/{{.Architecture}}"};
            try { return ContextDocker(info,null,10000); }
            catch (InvalidOperationException) {
                // 已安装但未启动时，由用户的「启动飞连」操作唤起 Docker Desktop。
                string app=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"Docker","Docker","Docker Desktop.exe");
                if(!File.Exists(app)) throw;
                var current=Process.GetCurrentProcess();
                bool active=false;
                foreach(var desktop in Process.GetProcessesByName("Docker Desktop")) {
                    using(desktop) { if(desktop.SessionId==current.SessionId) active=true; }
                }
                if(!active) Process.Start(new ProcessStartInfo(app) { UseShellExecute=true });
                else throw;
            }
            var wait=Stopwatch.StartNew();
            while(true) {
                Thread.Sleep(1500);
                try { return ContextDocker(info,null,10000); }
                catch(InvalidOperationException) { if(wait.Elapsed.TotalSeconds>=90)throw; }
            }
        }
        static string StorePassword(string company,string account,string password) {
            string id=Guid.NewGuid().ToString("D"), volume=Volume(id);
            QueuePasswordCleanup(company,id);
            ContextDocker(new[]{"volume","create",volume});
            var record=new Dictionary<string,string>{{"company",company},{"username",account},{"password",password}};
            ContextDocker(new[]{"run","--rm","-i","--pull","never","--network","none","--read-only",
                "--cap-drop","ALL","--security-opt","no-new-privileges","--mount",
                "type=volume,src="+volume+",dst=/run/secrets,volume-nocopy","--entrypoint","/bin/sh",
                Image,"-ec","umask 077; set -C; cat > /run/secrets/wayloom-corplink; test -s /run/secrets/wayloom-corplink"},
                input:Runtime.Json.Serialize(record));
            return id;
        }
        static void QueuePasswordCleanup(string company,string id) {
            Directory.CreateDirectory(PendingPasswords);
            Runtime.Write(Path.Combine(PendingPasswords,id),company);
        }
        static string RetryPasswordCleanup() {
            if(!Directory.Exists(PendingPasswords)) return "";
            var failures=new List<string>();
            foreach(string marker in Directory.GetFiles(PendingPasswords)) {
                string id=Path.GetFileName(marker);
                Guid parsed;
                if(!Guid.TryParseExact(id,"D",out parsed)) continue;
                try {
                    string owner=File.ReadAllText(marker);
                    if(String.IsNullOrWhiteSpace(owner)) throw new InvalidDataException("缺少凭据所属企业。");
                    // 配置可能在上次退出前已成功切换。只删除该企业不再引用的卷。
                    if(!String.Equals(PasswordId(owner),id,StringComparison.OrdinalIgnoreCase))
                        ContextDocker(new[]{"volume","rm","--force",Volume(id)});
                    File.Delete(marker);
                } catch(Exception e) { failures.Add(e.Message); }
            }
            return failures.Count==0 ? "" : " 旧凭据清理将在下次启动重试。"+String.Join(" ",failures);
        }
        // 停止旧客户端后清除账号相关的设备和会话信息，保留本企业的本地网络设置。
        static void SetLogin(string company,string id) {
            string path=ConfigPath(company);
            var data=Config(Path.Combine(Runtime.Base,"corplink.example.json"));
            data["company_name"]=company;
            if(File.Exists(path)) {
                var previous=Config(path);
                foreach(string key in new[]{"interface_name","device_name","socks5_listen","socks5_username","socks5_password",
                    "route_mode","force_protocol","vpn_server_name","vpn_select_strategy","vpn_additional_routes",
                    "vpn_additional_domains","vpn_allowed_routes","vpn_disallowed_routes"}) {
                    object value;
                    if(previous.TryGetValue(key,out value) && value!=null) data[key]=value;
                }
                object owner;
                if(previous.TryGetValue("company_name",out owner) && company==(owner as string)) {
                    foreach(string key in new[]{"server","directory_gateway_tls"}) {
                        object value;
                        if(previous.TryGetValue(key,out value)) data[key]=value;
                    }
                }
                object iface;
                string name=data.TryGetValue("interface_name",out iface)?iface as string:null;
                if(String.IsNullOrEmpty(name)) name="corplink";
                if(name.IndexOfAny(Path.GetInvalidFileNameChars())>=0) throw new InvalidDataException("无效的飞连接口名。");
                File.Delete(Path.Combine(Folder(company),name+"_cookies.json"));
            }
            if(id!="") data["wayloom_password_id"]=id;
            Directory.CreateDirectory(Folder(company));
            Runtime.Write(path,Runtime.Json.Serialize(data));
        }
        internal static string Start(string company,bool usePassword,string account,string password) {
            // 同一 Windows 用户可有多个桌面会话，清理队列与配置切换共用一把文件锁。
            Directory.CreateDirectory(Root);
            using(File.Open(Path.Combine(Root,"login.lock"),FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None))
                return StartLocked(company,usePassword,account,password);
        }
        static string StartLocked(string company,bool usePassword,string account,string password) {
            company=company.Trim();
            if(company.Length==0 || company.Length>200) throw new ArgumentException("请输入飞连企业识别码。");
            string old=Company, previous=PasswordId(company);
            account=account.Trim();
            bool reuse=usePassword && old==company && previous!="" && account=="" && password=="";
            if(usePassword && !reuse && (account=="" || password==""))
                throw new ArgumentException("请同时填写飞连账号和密码。");
            string engine=EnsureEngine();
            if(engine!="linux/x86_64" && engine!="linux/amd64") throw new InvalidOperationException("需要 x64 Linux 容器引擎，当前为 "+engine);
            if(old!="" && old!=company && Compose(old,"","ps","-q","corplink")!="")
                throw new InvalidOperationException("请先停止当前企业的飞连，再切换企业。");
            // Docker Desktop 的 containerd 和经典镜像存储分别可能报告清单或配置摘要。
            string[] ids=File.ReadAllLines(Path.Combine(Runtime.Base,"corplink-image.id"));
            string images=ContextDocker(new[]{"image","ls","--no-trunc","--quiet",Image});
            if(images=="" || Array.IndexOf(ids,images)<0)
                ContextDocker(new[]{"image","load","--input",Path.Combine(Runtime.Base,"corplink-linux-amd64.tar.gz")},null,300000);
            string[] image=ContextDocker(new[]{"image","inspect","--format","{{.Id}} {{.Os}}/{{.Architecture}} {{index .Config.Labels \"io.wayloom.corplink.password-file\"}}",Image}).Split(' ');
            if(image.Length!=3 || Array.IndexOf(ids,image[0])<0 || image[1]!="linux/amd64" || image[2]!="1")
                throw new InvalidDataException("飞连镜像与本版本不匹配，请使用完整的 Windows 安装包。");
            bool change=usePassword ? !reuse : previous!="";
            string next=usePassword && change ? StorePassword(company,account,password) : "";
            if(old!="" && (old!=company || change)) {
                Compose(old,"","rm","--stop","--force","corplink");
                if(old!=company) {
                    string retiring=PasswordId(old);
                    if(retiring!="") { QueuePasswordCleanup(old,retiring); SetLogin(old,""); }
                }
            }
            if(change && previous!="") QueuePasswordCleanup(company,previous);
            if(change || !File.Exists(ConfigPath(company))) SetLogin(company,next);
            // 启动部分完成时也能针对本用户的 Compose 项目停止或重试。
            Runtime.Write(Selection,company);
            Compose(company,reuse ? previous : next,"up","-d","--no-build","--pull","never","corplink");
            return (usePassword ? "飞连容器已启动，正在自动登录。" : "飞连容器已启动，等待授权状态。")+RetryPasswordCleanup();
        }
        internal static string Status() {
            string company=Company;
            if(company=="" || Compose(company,"","ps","-q","corplink")=="") return "stopped";
            return Runtime.Get("http://127.0.0.1:18080/auth-status").Trim();
        }
        internal static void Stop() {
            string company=Company;
            if(company!="") Compose(company,"","stop","corplink");
        }
        internal static void Authorize() {
            if(Status()!="pending") throw new InvalidOperationException("当前没有待完成的飞书授权。");
            Process.Start(new ProcessStartInfo("http://127.0.0.1:18080/"){ UseShellExecute=true });
        }
    }
}
