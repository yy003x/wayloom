using System;
using System.IO;
using System.Threading;
using System.Windows.Forms;

namespace Wayloom {
    static class Program {
        [STAThread] static int Main(string[] args) {
            try {
                if(args.Length!=0) {
                    Console.SetIn(new StreamReader(Console.OpenStandardInput(),Runtime.Utf8));
                    Console.SetOut(new StreamWriter(Console.OpenStandardOutput(),Runtime.Utf8){AutoFlush=true});
                    Console.SetError(new StreamWriter(Console.OpenStandardError(),Runtime.Utf8){AutoFlush=true});
                }
                if(args.Length>=1 && (args[0]=="--desktop-session" || args[0]=="--desktop-call")) {
                    return DesktopSession.MainAction(args);
                }
                if(args.Length==2 && args[0]=="--proxy-guard"){ProxySettings.Guard(Int32.Parse(args[1]));return 0;}
                bool first;
                using(var instance=new Mutex(true,@"Local\Wayloom.Tray."+System.Security.Principal.WindowsIdentity.GetCurrent().User.Value,out first)) {
                    if(!first) {
                        if(args.Length!=0) throw new InvalidOperationException("请先退出已打开的 Wayloom 托盘。");
                        MessageBox.Show("Wayloom 已在运行，请从通知区域打开。");return 0;
                    }
                    Runtime.Init();
                    ProxySettings.Recover();
                    if((args.Length==2 || args.Length==3) && args[0]=="--check-corplink") {
                        try {
                            Console.WriteLine(CorpLink.Start(args[1]));
                            Console.WriteLine("auth-status="+CorpLink.Status());
                            if(args.Length==3) Console.WriteLine(Runtime.Probe(args[2],true));
                        } finally { CorpLink.Stop(); }
                        return 0;
                    }
                    if(args.Length==2 && args[0]=="--check") {
                        var r=new Runtime(); try {r.Start(); Console.WriteLine(r.Check(args[1]));} finally {r.Stop();} return 0;
                    }
                    Application.EnableVisualStyles(); Application.SetCompatibleTextRenderingDefault(false);
                    using (var panel=new Panel()) Application.Run(panel);
                }
                return 0;
            } catch(Exception x) { if(args.Length!=0) Console.Error.WriteLine(x.Message);else MessageBox.Show(x.Message,"Wayloom");return 1; }
        }
    }
}
