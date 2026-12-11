using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Net;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace Wayloom {
    internal sealed class Panel : Form {
        readonly Runtime runtime=new Runtime();
        readonly NotifyIcon tray=new NotifyIcon();
        readonly TabControl tabs=new TabControl { Dock=DockStyle.Fill };
        readonly Label status=new Label { AutoSize=true, Padding=new Padding(6), Text="本地代理已停止" };
        readonly TextBox editor=new TextBox { Multiline=true, AcceptsTab=true, ScrollBars=ScrollBars.Both,
            WordWrap=false, Dock=DockStyle.Fill, Font=new Font("Consolas",10) };
        readonly TextBox company=new TextBox {Width=230}, probe=new TextBox {Width=350};
        readonly ComboBox login=new ComboBox {DropDownStyle=ComboBoxStyle.DropDownList,Width=110};
        readonly TextBox account=new TextBox {Width=180}, password=new TextBox {Width=170,UseSystemPasswordChar=true};
        readonly TextBox subscription=new TextBox { Width=275, UseSystemPasswordChar=true };
        readonly Label corpState=new Label {AutoSize=true,Padding=new Padding(4),Text="尚未查询"};
        readonly System.Windows.Forms.Timer timer=new System.Windows.Forms.Timer {Interval=2000};
        bool busy,quitting,waiting,opened;
        string saved;
        static FlowLayoutPanel Row() { return new FlowLayoutPanel{Dock=DockStyle.Top,AutoSize=true,WrapContents=true,Padding=new Padding(5)}; }
        static Label LabelFor(string s) { return new Label {Text=s,AutoSize=true,Padding=new Padding(2,6,2,0)}; }
        Button ButtonFor(string text, Action action) {
            var button=new Button {Text=text,AutoSize=true};
            button.Click+=(s,e)=>{ try { action(); } catch(Exception x){ Error(x); } };
            return button;
        }
        public Panel() {
            Text="Wayloom · 织路"; Size=new Size(820,560); MinimumSize=new Size(620,420);
            StartPosition=FormStartPosition.CenterScreen; Font=new Font("Microsoft YaHei UI",9);
            Icon=SystemIcons.Application;
            var proxy=new TabPage("本地代理"); var config=new TabPage("节点与规则"); var corp=new TabPage("飞连内网");
            tabs.TabPages.AddRange(new[]{proxy,config,corp}); Controls.Add(tabs);
            var toolbar=Row(); var flags=Row();
            toolbar.Controls.Add(ButtonFor("启动代理",()=>Job(()=>{ runtime.Start(); return "本地代理运行中"; })));
            toolbar.Controls.Add(ButtonFor("停止代理",()=>Job(()=>{ runtime.Stop(); return "本地代理已停止"; })));
            toolbar.Controls.Add(ButtonFor("活动连接",()=>ShowText("活动连接",runtime.Connections())));
            toolbar.Controls.Add(ButtonFor("运行日志",()=> {
                string log=Path.Combine(Runtime.Data,"sing-box.log");
                if(!File.Exists(log)) throw new FileNotFoundException("尚无运行日志。");
                Process.Start(Path.Combine(Environment.SystemDirectory,"notepad.exe"),"\""+log+"\"");
            }));
            var sys=new CheckBox {Text="Windows 系统代理",AutoSize=true};
            var tun=new CheckBox {Text="TUN 整机分流（管理员）",AutoSize=true};
            flags.Controls.AddRange(new Control[]{sys,tun,ButtonFor("保存入口设置",()=>{
                if(editor.Text!=saved) throw new InvalidOperationException("请先保存或重新载入编辑中的配置。");
                var obj=Runtime.Json.Deserialize<Dictionary<string,object>>(saved);
                obj["tun"]=tun.Checked; obj["system_proxy"]=sys.Checked;
                Job(()=>{runtime.Save(Runtime.Json.Serialize(obj)); return "入口设置已保存，下次启动生效。";},Reload);
            })});
            proxy.Controls.Add(flags); proxy.Controls.Add(toolbar);
            var files=Row(); files.Controls.Add(ButtonFor("导入文件",()=>{
                using(var dlg=new OpenFileDialog{Filter="Wayloom / Clash|*.json;*.yaml;*.yml|所有文件|*.*"}) {
                    if(dlg.ShowDialog()!=DialogResult.OK) return;
                    if(new FileInfo(dlg.FileName).Length>4194304) throw new IOException("文件超过 4 MiB。");
                    string data=File.ReadAllText(dlg.FileName);
                    Preview(()=>runtime.Import(data,null,false));
                }
            }));
            files.Controls.Add(ButtonFor("保存配置",()=>{
                string text=editor.Text; Job(()=>{ runtime.Save(text); return "配置已通过内核校验并保存。"; },Reload);
            }));
            files.Controls.Add(ButtonFor("重新载入",()=>{ if(Discard()) Reload(); }));
            var online=Row(); online.Controls.AddRange(new Control[]{LabelFor("HTTPS 订阅"),subscription,
                ButtonFor("导入订阅",()=>Download(false)), ButtonFor("刷新已存订阅",()=>Download(true))});
            config.Controls.Add(editor); config.Controls.Add(online); config.Controls.Add(files);
            var org=Row(); org.Controls.AddRange(new Control[]{LabelFor("企业识别码"),company,LabelFor("登录方式"),login});
            login.Items.AddRange(new[]{"飞书授权","账号密码"});
            var fields=Row(); fields.Controls.AddRange(new Control[]{LabelFor("用户名、手机号或邮箱"),account,LabelFor("密码"),password});
            var hint=Row(); hint.Controls.Add(LabelFor("凭据保存在当前 Windows 用户的加密存储。使用已保存的账号时，两项都留空。"));
            var controls=Row();
            controls.Controls.Add(ButtonFor("启动飞连",()=>{
                string name=company.Text, user=account.Text, secret=password.Text;
                bool usePassword=login.SelectedIndex==1;
                password.Clear(); corpState.Text="正在启动内置飞连…";
                Job(()=>CorpLink.Start(name,usePassword,user,secret),()=>{account.Clear();waiting=true;opened=false;corpState.Text="正在连接…";});
            }));
            var authorize=ButtonFor("打开授权页",()=>Job(()=>{CorpLink.Authorize();return "已打开本人授权页面。";}));
            controls.Controls.Add(authorize);
            login.SelectedIndexChanged+=(s,e)=>{
                bool usePassword=login.SelectedIndex==1;
                fields.Visible=hint.Visible=usePassword; authorize.Visible=!usePassword;
                account.Clear(); password.Clear();
            };
            company.TextChanged+=(s,e)=>{account.Clear();password.Clear();};
            login.SelectedIndex=0;
            controls.Controls.Add(ButtonFor("查询状态",()=>CheckCorp(false)));
            controls.Controls.Add(ButtonFor("停止飞连",()=>Job(()=>{CorpLink.Stop();return "飞连已停止";},()=>{waiting=false;corpState.Text="已停止";})));
            controls.Controls.Add(corpState);
            var check=Row(); check.Controls.AddRange(new Control[]{LabelFor("内网站点"),probe,ButtonFor("测试内网",()=>{
                string url=probe.Text; Job(()=>"飞连内网 "+Runtime.Probe(url,true));
            })});
            corp.Controls.Add(check); corp.Controls.Add(controls); corp.Controls.Add(hint); corp.Controls.Add(fields); corp.Controls.Add(org);
            var footer=new PanelFooter(); footer.Controls.Add(status); Controls.Add(footer);
            tray.Icon=Icon; tray.Text="Wayloom · 织路"; tray.Visible=true;
            var menu=new ContextMenuStrip(); menu.Items.Add("打开 Wayloom",null,(s,e)=>Reveal());
            menu.Items.Add("退出",null,(s,e)=>Quit()); tray.ContextMenuStrip=menu; tray.DoubleClick+=(s,e)=>Reveal();
            FormClosing+=(s,e)=>{
                if(e.CloseReason==CloseReason.UserClosing && !quitting){ e.Cancel=true; Hide(); }
                else { timer.Stop(); tray.Visible=false; try { CorpLink.Stop(); } finally { runtime.Stop(); } }
            };
            timer.Tick+=(s,e)=>{if(busy)return; try {runtime.CheckExit();if(waiting || (CorpLink.Started && tabs.SelectedTab==corp))CheckCorp(true);}catch(Exception x){Error(x);} };
            Load+=(s,e)=>{
                Reload(); company.Text=CorpLink.Company;
                try { login.SelectedIndex=CorpLink.HasPassword(company.Text)?1:0; }
                catch(Exception x) { corpState.Text="配置异常，仍可查询或停止飞连。"+x.Message; }
                timer.Start();
            };
            editor.TextChanged+=(s,e)=>{
                if(editor.Text!=saved)return;
                try {
                    var obj=Runtime.Json.Deserialize<Dictionary<string,object>>(saved);
                    sys.Checked=Convert.ToBoolean(obj["system_proxy"]); tun.Checked=Convert.ToBoolean(obj["tun"]);
                    object checks;
                    if(obj.TryGetValue("tun_checks",out checks)) {
                        object url; if(((Dictionary<string,object>)checks).TryGetValue("company_url",out url)) probe.Text=(string)url;
                    }
                } catch(Exception x){Error(x);}
            };
        }
        sealed class PanelFooter : FlowLayoutPanel {
            internal PanelFooter() { Dock=DockStyle.Bottom;AutoSize=true; }
        }
        bool Discard() { return editor.Text==saved || MessageBox.Show(this,"放弃尚未保存的编辑？","Wayloom",MessageBoxButtons.YesNo)==DialogResult.Yes; }
        void Reload() { saved=File.ReadAllText(Runtime.Profile);editor.Text=saved; }
        void Preview(Func<string> read) {
            if(!Discard())return;
            string result=null;
            Job(()=>{result=read();return "已生成导入预览，确认后点击“保存配置”。";},()=>editor.Text=result);
        }
        void Download(bool refresh) {
            string url=subscription.Text.Trim();
            string sourceId=null;
            if(refresh) {
                var p=Runtime.Json.Deserialize<Dictionary<string,object>>(saved);
                object sub;
                if(!p.TryGetValue("subscription",out sub)) throw new InvalidOperationException("尚未保存订阅。");
                sourceId=(string)((Dictionary<string,object>)sub)["id"];
            }
            Preview(()=>{
                var source=new Dictionary<string,string>{{refresh?"source_id":"url",refresh?sourceId:url}};
                string data=Runtime.Run(Runtime.Helper,new[]{"desktop","fetch-subscription"},Runtime.Json.Serialize(source));
                return runtime.Import(data,refresh?null:url,refresh,sourceId);
            });
        }
        void CheckCorp(bool automatic) {
            string state="";
            Job(()=>{
                try { state=CorpLink.Status(); } catch(WebException) { if(!automatic)throw; state="connecting"; }
                if(state=="pending" && automatic && !opened) CorpLink.Authorize();
                return null;
            },()=>{
                if(state=="pending" && automatic)opened=true;
                waiting=state=="pending" || state=="connecting";
                corpState.Text=state=="ready"?"隧道就绪 · SOCKS5 127.0.0.1:1080":state=="pending"?"等待本人授权":
                    state=="connecting"?"正在连接…":state=="stopped"?"已停止":
                    "登录失败，请核对凭据或重新授权。";
            });
        }
        async void Job(Func<string> work,Action done=null) {
            if(busy)return; busy=true; tabs.Enabled=false;
            try { string msg=await Task.Run(work); if(done!=null)done(); if(msg!=null)status.Text=msg; }
            catch(Exception x) { waiting=false; Error(x); }
            finally { tabs.Enabled=true;busy=false; }
        }
        void Error(Exception x){ status.Text=x.Message;MessageBox.Show(this,x.Message,"Wayloom",MessageBoxButtons.OK,MessageBoxIcon.Warning); }
        void Reveal(){ Show();WindowState=FormWindowState.Normal;Activate(); }
        void Quit(){ if(busy || !Discard())return; try {CorpLink.Stop();runtime.Stop();quitting=true;Close();}catch(Exception x){Error(x);} }
        void ShowText(string title,string text) {
            using(var dialog=new Form{Text=title,Size=new Size(720,450),StartPosition=FormStartPosition.CenterParent})
            { dialog.Controls.Add(new TextBox{Text=text,Multiline=true,ReadOnly=true,Dock=DockStyle.Fill,ScrollBars=ScrollBars.Both});dialog.ShowDialog(this); }
        }
    }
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
