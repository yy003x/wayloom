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
        static string Project { get { return "wayloom-"+Hash(WindowsIdentity.GetCurrent().User.Value).Substring(0,16); } }
        static string Hash(string text) {
            using(var sha=SHA256.Create()) return BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(text))).Replace("-","").ToLowerInvariant();
        }
        internal static string Company { get { return File.Exists(Selection)?File.ReadAllText(Selection):""; } }
        static string Folder(string company) { return Path.Combine(Root,Hash(company)); }
        static string ContextDocker(string[] args,IDictionary<string,string> env=null,int timeout=90000) {
            string cli=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                "Docker","Docker","resources","bin","docker.exe");
            if(!File.Exists(cli)) throw new FileNotFoundException("飞连需要 Docker Desktop。请安装并启动 WSL 2 Linux 容器引擎。",cli);
            var command=new List<string>{"--context","desktop-linux"}; command.AddRange(args);
            return Runtime.Run(cli,command.ToArray(),null,env,timeout);
        }
        static string Compose(string company,params string[] args) {
            var command=new List<string>{"compose","--project-name",Project,"-f",Path.Combine(Runtime.Base,"compose.yaml"),
                "-f",Path.Combine(Runtime.Base,"compose.windows.yaml")};
            command.AddRange(args);
            var env=new Dictionary<string,string> { {"CORPLINK_DATA_DIR",Folder(company)},
                {"WAYLOOM_CORPLINK_CONTAINER",Project+"-corplink"}, {"CORPLINK_PROBES",""} };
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
        internal static string Start(string company) {
            company=company.Trim();
            if(company.Length==0 || company.Length>200) throw new ArgumentException("请输入飞连企业识别码。");
            string engine=EnsureEngine();
            if(engine!="linux/x86_64" && engine!="linux/amd64") throw new InvalidOperationException("需要 x64 Linux 容器引擎，当前为 "+engine);
            string old=Company;
            if(old!="" && old!=company && Compose(old,"ps","-q","corplink")!="")
                throw new InvalidOperationException("请先停止当前企业的飞连，再切换企业。");
            string id=File.ReadAllText(Path.Combine(Runtime.Base,"corplink-image.id")).Trim();
            const string tag="wayloom/corplink:1.0.1-amd64";
            string images=ContextDocker(new[]{"image","ls","--no-trunc","--quiet",tag});
            if(images!=id) ContextDocker(new[]{"image","load","--input",Path.Combine(Runtime.Base,"corplink-linux-amd64.tar.gz")},null,300000);
            if(ContextDocker(new[]{"image","inspect","--format","{{.Id}} {{.Os}}/{{.Architecture}}",tag})!=id+" linux/amd64")
                throw new InvalidDataException("飞连镜像版本或架构不匹配。");
            string dir=Folder(company); Directory.CreateDirectory(dir);
            string config=Path.Combine(dir,"config.json");
            if(!File.Exists(config)) {
                var data=Runtime.Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(Path.Combine(Runtime.Base,"corplink.example.json")));
                data["company_name"]=company; Runtime.Write(config,Runtime.Json.Serialize(data));
            }
            // 启动部分完成时也能针对本用户的 Compose 项目停止或重试。
            Runtime.Write(Selection,company);
            Compose(company,"up","-d","--no-build","--pull","never","corplink");
            return "飞连容器已启动，等待授权状态。";
        }
        internal static string Status() {
            string company=Company;
            if(company=="" || Compose(company,"ps","-q","corplink")=="") return "stopped";
            return Runtime.Get("http://127.0.0.1:18080/auth-status").Trim();
        }
        internal static void Stop() {
            if(Company!="") Compose(Company,"stop","corplink");
        }
        internal static void Authorize() {
            if(Status()!="pending") throw new InvalidOperationException("当前没有待完成的飞连授权。");
            Process.Start(new ProcessStartInfo("http://127.0.0.1:18080/"){ UseShellExecute=true });
        }
    }
}
