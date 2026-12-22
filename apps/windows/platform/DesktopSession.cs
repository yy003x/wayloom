using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Net;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Threading;

namespace Wayloom {
    internal static class DesktopSession {
        static readonly SecurityIdentifier User = WindowsIdentity.GetCurrent().User;
        static readonly string MutexName = @"Local\Wayloom.Tray."+User.Value;
        static readonly string SharedOwnerName = @"Local\Wayloom.SharedTray."+User.Value;
        static readonly string PipeName = "Wayloom."+User.Value+"."+Process.GetCurrentProcess().SessionId;
        const int Limit=42*1024*1024;
        [ThreadStatic] static NamedPipeServerStream progressPipe;
        [ThreadStatic] static bool dispatching;
        static volatile bool shuttingDown;

        [DllImport("kernel32.dll",SetLastError=true)]
        static extern bool PeekNamedPipe(SafePipeHandle pipe,IntPtr data,uint size,IntPtr read,IntPtr available,IntPtr remaining);

        internal static void CheckCancellation() {
            if(shuttingDown || (progressPipe!=null && !PeekNamedPipe(progressPipe.SafePipeHandle,IntPtr.Zero,0,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero)))
                throw new OperationCanceledException("操作已强制停止");
        }
        internal static void Phase(string message) {
            CheckCancellation();
            if(progressPipe!=null) Write(progressPipe,Runtime.Json.Serialize(new {phase=message}));
        }
        internal static bool WaitForCommand(Process process,int timeout) {
            if(!dispatching) return process.WaitForExit(timeout);
            var elapsed=Stopwatch.StartNew();
            while(!process.WaitForExit(150)) {
                try { CheckCancellation(); }
                catch(OperationCanceledException) {
                    if(!process.HasExited) process.Kill();
                    throw;
                }
                if(timeout>=0 && elapsed.ElapsedMilliseconds>=timeout) return false;
            }
            return true;
        }

        internal static string ReadCommandLine(Process process,int timeout) {
            var line=process.StandardOutput.ReadLineAsync();
            var elapsed=Stopwatch.StartNew();
            while(!line.Wait(150)) {
                CheckCancellation();
                if(elapsed.ElapsedMilliseconds>=timeout) throw new TimeoutException("等待后台响应超时");
            }
            return line.GetAwaiter().GetResult();
        }

        internal static int MainAction(string[] args) {
            if(args.Length==1 && args[0]=="--desktop-session") {
                bool first;
                using(var shared=new Mutex(false,SharedOwnerName))
                using(var owner=new Mutex(true,MutexName,out first)) {
                    if(!first) throw new IOException("当前用户的 Wayloom 托盘已在运行。");
                    try { Runtime.Init(recoverProxy:true); }
                    catch(Exception ex) { Console.WriteLine(Runtime.Json.Serialize(new {error=ex.Message})); throw; }
                    Serve(new Runtime());
                }
                return 0;
            }
            if(args.Length!=2 || args[0]!="--desktop-call") throw new ArgumentException("无效的会话请求。");
            var request=new Dictionary<string,string>{{"action",args[1]},{"input",Console.In.ReadToEnd()}};
            string result=Call(request);
            Console.Write(result);
            return 0;
        }

        static PipeSecurity Permissions() {
            var acl=new PipeSecurity();
            acl.SetAccessRuleProtection(true,false);
            acl.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.NetworkSid,null),
                PipeAccessRights.FullControl,AccessControlType.Deny));
            acl.AddAccessRule(new PipeAccessRule(User,PipeAccessRights.FullControl,AccessControlType.Allow));
            return acl;
        }
        static void Serve(Runtime runtime) {
            using(var ended=new ManualResetEvent(false)) {
                var monitor=new Thread(()=>{
                    try { while(Console.In.Read()!=-1){} }
                    catch(IOException ex) { Console.Error.WriteLine(ex.Message); }
                    finally { shuttingDown=true; ended.Set(); }
                    // 窗口已经退出。会话若卡在管道或来宾操作，只在没有持锁保存或回滚时兜底退出。
                    Thread.Sleep(30000);
                    for(;;) {
                        try { using(Runtime.ProfileLock()) Environment.Exit(1); }
                        catch(IOException ex) {
                            int code=ex.HResult & 0xffff;
                            if(code!=32 && code!=33) { Console.Error.WriteLine(ex.Message); return; }
                        }
                        Thread.Sleep(250);
                    }
                }) { IsBackground=true };
                monitor.Start();
                bool announced=false;
                try {
                    while(!ended.WaitOne(0)) {
                        using(var pipe=new NamedPipeServerStream(PipeName,PipeDirection.InOut,1,PipeTransmissionMode.Byte,
                            PipeOptions.Asynchronous,8192,8192,Permissions())) {
                            var accept=pipe.BeginWaitForConnection(null,null);
                            if(!announced){ Console.WriteLine("READY"); Console.Out.Flush(); announced=true; }
                            using(var wait=accept.AsyncWaitHandle) {
                                for(;;) {
                                    int ready=WaitHandle.WaitAny(new WaitHandle[]{ended,wait},1000);
                                    if(ready==0)return;
                                    if(ready==1)break;
                                    try { runtime.CheckExit(); } catch(Exception ex) { Console.Error.WriteLine(ex.Message); }
                                }
                                pipe.EndWaitForConnection(accept);
                            }
                            try {
                                var request=Runtime.Json.Deserialize<Dictionary<string,string>>(Read(pipe));
                                string result=null,error=null;
                                try {
                                    dispatching=true;
                                    progressPipe=request.ContainsKey("progress") ? pipe : null;
                                    CheckCancellation();
                                    runtime.CheckExit();result=Dispatch(runtime,request["action"],request["input"]);
                                }
                                catch(Runtime.StopRequiredException ex){error=Runtime.Json.Serialize(new {code="stop_required",message=ex.Message});}
                                catch(Exception ex){error=ex.Message;}
                                finally { progressPipe=null; dispatching=false; }
                                Write(pipe,Runtime.Json.Serialize(new {result=result,error=error}));
                            } catch(IOException ex) { if(ended.WaitOne(0)) return; Console.Error.WriteLine(ex.Message); }
                            catch(ArgumentException ex) { Console.Error.WriteLine(ex.Message); }
                        }
                    }
                } finally { try { CorpLink.Stop(); } finally { runtime.Stop(); } }
            }
        }

        [DllImport("kernel32.dll",SetLastError=true)]
        static extern bool GetNamedPipeServerProcessId(SafePipeHandle pipe,out uint pid);
        [DllImport("kernel32.dll",SetLastError=true)]
        static extern bool GetNamedPipeServerSessionId(SafePipeHandle pipe,out uint session);
        [DllImport("kernel32.dll",SetLastError=true)]
        static extern SafeProcessHandle OpenProcess(uint access,bool inherit,uint pid);
        [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
        static extern bool QueryFullProcessImageName(SafeProcessHandle process,uint flags,StringBuilder path,ref int size);
        [DllImport("advapi32.dll",SetLastError=true)]
        static extern bool OpenProcessToken(SafeProcessHandle process,uint access,out SafeAccessTokenHandle token);

        // 在同一已连接的管道发送任何请求之前，用内核报告的进程核对用户、会话及随包程序。
        static void VerifyServer(NamedPipeClientStream pipe) {
            uint pid,session;
            if(!GetNamedPipeServerProcessId(pipe.SafePipeHandle,out pid) ||
               !GetNamedPipeServerSessionId(pipe.SafePipeHandle,out session))
                throw new Win32Exception();
            using(var self=Process.GetCurrentProcess())
            using(var peer=OpenProcess(0x1000,false,pid)) { // PROCESS_QUERY_LIMITED_INFORMATION
                if(peer.IsInvalid) throw new Win32Exception();
                var path=new StringBuilder(32768);
                int size=path.Capacity;
                if(!QueryFullProcessImageName(peer,0,path,ref size)) throw new Win32Exception();
                string expected=Path.GetFullPath(Path.Combine(Runtime.Base,"Wayloom.Platform.exe"));
                if(session!=(uint)self.SessionId || !String.Equals(path.ToString(),expected,StringComparison.OrdinalIgnoreCase))
                    throw new IOException("无法确认当前会话的 Wayloom 控制程序。");
                SafeAccessTokenHandle token;
                if(!OpenProcessToken(peer,8,out token)) throw new Win32Exception(); // TOKEN_QUERY
                using(token)
                using(var identity=new WindowsIdentity(token.DangerousGetHandle())) {
                    if(!User.Equals(identity.User)) throw new IOException("Wayloom 控制程序属于其他用户。");
                }
            }
        }

        static bool SharedOwnerExists() {
            Mutex shared;
            if(!Mutex.TryOpenExisting(SharedOwnerName,out shared)) return false;
            shared.Dispose();
            return true;
        }

        static bool IsNativePanelHost(string path) {
            try { AssemblyName.GetAssemblyName(path); return true; }
            catch(BadImageFormatException) { return false; }
        }

        static bool TryConnect(NamedPipeClientStream pipe) {
            try { pipe.Connect(180); return true; }
            catch(TimeoutException) { return false; }
            catch(IOException ex) {
                // .NET Framework 在已有客户端占用管道时也会用 Win32 ERROR_SEM_TIMEOUT 表示等待超时。
                if(ex.HResult!=unchecked((int)0x80070079)) throw;
                return false;
            }
        }

        static string Call(Dictionary<string,string> request) {
            string dir=Environment.GetEnvironmentVariable("WAYLOOM_OPERATION_DIR");
            if(!String.IsNullOrEmpty(dir)) request["progress"]="1";
            string action=request["action"];
            bool needsOwner=action=="restart" || action=="start" || action=="corp-start" || action=="corp-reconfigure";
            using(var pipe=new NamedPipeClientStream(".",PipeName,PipeDirection.InOut,PipeOptions.None,TokenImpersonationLevel.Identification)) {
                if(!TryConnect(pipe)) {
                    bool first;
                    using(var mutex=new Mutex(true,MutexName,out first)) {
                        if(first && !needsOwner) { Runtime.Init(); return Dispatch(new Runtime(),action,request["input"]); }
                    }
                    string host=Path.Combine(Runtime.Base,"Wayloom.exe");
                    if((first && IsNativePanelHost(host)) || (!first && !SharedOwnerExists()))
                        throw new IOException("当前 WinForms 托盘不支持会话命令。请在原生面板操作，或退出后使用共享桌面包。");
                    if(needsOwner && first) {
                        if(Environment.GetEnvironmentVariable("WAYLOOM_DESKTOP_MANAGED")=="1")
                            throw new IOException("桌面会话已关闭");
                        Process.Start(host).Dispose();
                    }
                    // 已有宿主可能正在执行内核启动或 VM 操作，禁止创建第二个控制者。
                    pipe.Connect(90000);
                }
                VerifyServer(pipe);
                if(dir!=null && !File.Exists(Path.Combine(dir,"active"))) throw new OperationCanceledException("操作已强制停止");
                Write(pipe,Runtime.Json.Serialize(request));
                for(;;) {
                    var reply=Runtime.Json.Deserialize<Dictionary<string,string>>(Read(pipe));
                    string phase;
                    if(dir!=null && reply.TryGetValue("phase",out phase)) {
                        File.WriteAllText(Path.Combine(dir,"phase"),phase,Runtime.Utf8);
                        continue;
                    }
                    if(reply["error"]!=null)throw new IOException(reply["error"]);
                    return reply["result"];
                }
            }
        }
        static string Read(Stream pipe) {
            using(var reader=new BinaryReader(pipe,Runtime.Utf8,true)) {
                int count=reader.ReadInt32();
                if(count<0 || count>Limit)throw new InvalidDataException("会话请求过大。");
                byte[] bytes=reader.ReadBytes(count);
                if(bytes.Length!=count)throw new EndOfStreamException();
                return Runtime.Utf8.GetString(bytes);
            }
        }
        static void Write(Stream pipe,string text) {
            byte[] bytes=Runtime.Utf8.GetBytes(text);
            if(bytes.Length>Limit)throw new InvalidDataException("会话消息过大。");
            using(var writer=new BinaryWriter(pipe,Runtime.Utf8,true)){writer.Write(bytes.Length);writer.Write(bytes);writer.Flush();}
        }
        static string Field(Dictionary<string,string> fields,string name) {
            string value;return fields.TryGetValue(name,out value)?value:"";
        }
        static string Dispatch(Runtime runtime,string action,string input) {
            switch(action) {
                case "status": return Runtime.Json.Serialize(runtime.Status());
                case "start": runtime.Start();return "代理已启动";
                case "restart": runtime.Start(true);return "代理已重启";
                case "stop": runtime.Stop();return "代理已停止";
                case "selection-context": return Runtime.Json.Serialize(runtime.SelectionContext());
                case "selection": return runtime.Selection();
                case "connections": return runtime.Connections();
                case "check-profile": Runtime.CheckProfile(input);return "配置校验通过";
                case "corp-rules-save": return runtime.SaveCorpRules(input);
                case "apply-routing-edit": return runtime.ApplyRoutingEdit(input);
                case "corp-rules-read": return Runtime.ReadCorpRules();
                case "apply-import": return runtime.ApplyDesktopImport(input);
                case "edit": case "credential": runtime.ApplyEdit(action,input);return "配置已保存，启动后生效";
                case "corp-status":
                    string company=CorpLink.Company;
                    if(Runtime.CompanyProbeError!=null) {
                        using(Runtime.ProfileLock()) Runtime.SyncCompanyProbe();
                        runtime.UpdateCompanyProbe();
                    }
                    string auth;
                    try { auth=CorpLink.Status(); } catch(WebException){auth="connecting";}
                    return Runtime.Json.Serialize(new { configured=company.Length>0, company=company,
                        method=CorpLink.HasPassword(company)?"password":"tps",auth=auth,notice="",probe_error=Runtime.CompanyProbeError,
                        vm=CorpLink.VmRunning?"Running":"Stopped" });
                case "corp-start": case "corp-reconfigure":
                    var fields=Runtime.Json.Deserialize<Dictionary<string,string>>(input);
                    string previousCompany=CorpLink.Company;
                    try {
                        return CorpLink.Connect(Field(fields,"company"),Field(fields,"method")=="password",Field(fields,"username"),Field(fields,"password"),action=="corp-reconfigure");
                    } finally {
                        if(previousCompany!=CorpLink.Company) runtime.UpdateCompanyProbe();
                    }
                case "corp-stop": CorpLink.Stop();return "飞连已停止";
                case "corp-force-stop": CorpLink.ForceStop();return "飞连已停止";
                case "corp-authorize": CorpLink.Authorize();return "已打开本人授权页";
                case "corp-probe": return Runtime.Probe(input,true);
                case "loopback": return Runtime.Loopback();
                case "interfaces": return PhysicalInterfaces();
                default: throw new ArgumentException("未知的 Windows 会话操作。");
            }
        }
        static string PhysicalInterfaces() {
            // Windows 的虚拟以太网卡也可有默认网关。只取有活动默认路由的硬件网卡，并按实际路由开销排序。
            const string script = @"$ErrorActionPreference='Stop'
[Console]::OutputEncoding=New-Object System.Text.UTF8Encoding($false)
$hardware=@{}
Get-NetAdapter -Physical | Where-Object Status -eq Up | ForEach-Object { $hardware[[int]$_.ifIndex]=$_.Name }
$routes=Get-NetRoute -PolicyStore ActiveStore | Where-Object {
    $_.DestinationPrefix -in '0.0.0.0/0','::/0' -and $hardware.ContainsKey([int]$_.InterfaceIndex)
}
$names=@($routes | Sort-Object { [long]$_.RouteMetric + [long]$_.InterfaceMetric } |
    ForEach-Object { $hardware[[int]$_.InterfaceIndex] } | Select-Object -Unique)
[Console]::Write((ConvertTo-Json -Compress -InputObject $names))";
            string powershell=Path.Combine(Environment.SystemDirectory,@"WindowsPowerShell\v1.0\powershell.exe");
            return Runtime.Run(powershell,new[]{"-NoProfile","-NonInteractive","-Command",script},null,null,15000);
        }
    }
}
