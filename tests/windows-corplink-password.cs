using System;
using System.IO;
using System.Reflection;

// 在发行包的 .NET Framework 环境中调用托盘使用的同一组启动、状态和关闭入口。
class PasswordCheck {
    static Type provider;
    static object Call(string name,params object[] args) {
        return provider.GetMethod(name,BindingFlags.NonPublic | BindingFlags.Static).Invoke(null,args);
    }
    static int Main(string[] args) {
        string company=args[0], dir=args[1], password=Guid.NewGuid().ToString("N");
        provider=Assembly.LoadFrom(Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"Wayloom.Platform.exe")).GetType("Wayloom.CorpLink",true);
        try {
            foreach(string mode in new[]{"new","reuse","sso"}) {
                bool use=mode!="sso";
                if(use) Call("Start",company,true,mode=="new"?"ci-user":"",mode=="new"?password:"");
                else Call("Connect",company,false,"","",true);
                if((string)Call("Status")!="connecting") throw new Exception("飞连授权服务未响应");
                string log=File.ReadAllText(Path.Combine(dir,"vm.log"));
                if(log.Contains(password) || log.Contains("ci-user") || log.Contains("Wayloom guest: waiting for login")!=use)
                    throw new Exception("凭据传递路径错误");
                if((bool)Call("HasPassword",company)!=use) throw new Exception("保存的凭据状态错误");
                Console.WriteLine("Windows login OK: "+mode);
                if(mode=="new") Call("Stop");
            }
        } finally { Call("Stop"); }
        return 0;
    }
}
