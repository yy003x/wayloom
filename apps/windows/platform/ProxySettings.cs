using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;

namespace Wayloom {
    internal sealed class ProxySettings {
        public int Flags { get; set; }
        public string Server { get; set; }
        public string Bypass { get; set; }

        [StructLayout(LayoutKind.Sequential)]
        struct Option { public int Key; public IntPtr Value; }
        [StructLayout(LayoutKind.Sequential)]
        struct List {
            public int Size; public IntPtr Connection; public int Count;
            public int FailedOption; public IntPtr Options;
        }
        [DllImport("wininet.dll", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern bool InternetQueryOptionW(IntPtr h, int option, ref List data, ref int size);
        [DllImport("wininet.dll", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern bool InternetSetOptionW(IntPtr h, int option, ref List data, int size);
        [DllImport("wininet.dll", EntryPoint="InternetSetOptionW", SetLastError=true)]
        static extern bool Notify(IntPtr h, int option, IntPtr data, int size);
        [DllImport("kernel32.dll")] static extern IntPtr GlobalFree(IntPtr handle);

        static ProxySettings Access(ProxySettings change) {
            int width = Marshal.SizeOf(typeof(Option));
            IntPtr buffer = Marshal.AllocHGlobal(width * 3);
            var values = new IntPtr[3];
            try {
                if (change != null) {
                    values[0] = new IntPtr(change.Flags);
                    values[1] = Marshal.StringToHGlobalUni(change.Server ?? "");
                    values[2] = Marshal.StringToHGlobalUni(change.Bypass ?? "");
                }
                for (int i = 0; i < 3; i++) Marshal.StructureToPtr(
                    new Option { Key=i+1, Value=values[i] }, IntPtr.Add(buffer,i*width),false);
                var list = new List { Size=Marshal.SizeOf(typeof(List)), Count=3, Options=buffer };
                int size = list.Size;
                if (change != null) {
                    if (!InternetSetOptionW(IntPtr.Zero,75,ref list,size)) throw new Win32Exception();
                    if (!Notify(IntPtr.Zero,39,IntPtr.Zero,0) || !Notify(IntPtr.Zero,37,IntPtr.Zero,0))
                        throw new Win32Exception();
                    return change;
                }
                if (!InternetQueryOptionW(IntPtr.Zero,75,ref list,ref size)) throw new Win32Exception();
                for (int i=0;i<3;i++) values[i] = ((Option)Marshal.PtrToStructure(
                    IntPtr.Add(buffer,i*width),typeof(Option))).Value;
                return new ProxySettings { Flags=values[0].ToInt32(), Server=Marshal.PtrToStringUni(values[1]),
                    Bypass=Marshal.PtrToStringUni(values[2]) };
            } finally {
                for (int i=1;i<3;i++) if (values[i]!=IntPtr.Zero) {
                    if (change==null) GlobalFree(values[i]); else Marshal.FreeHGlobal(values[i]);
                }
                Marshal.FreeHGlobal(buffer);
            }
        }

        public sealed class Lease { public ProxySettings Before { get; set; } public string Server { get; set; } }
        static string Journal { get { return Path.Combine(Runtime.Service,"system-proxy.json"); } }
        const string LocalBypass = "localhost;127.*;[::1]";
        internal static void Verify(string port) {
            var now=Access(null);
            if((now.Flags & 2)==0 || now.Server!="127.0.0.1:"+port) throw new InvalidOperationException("Windows 系统代理未生效。");
        }
        public static void Recover() {
            if (!File.Exists(Journal)) return;
            Lease lease = Runtime.Json.Deserialize<Lease>(File.ReadAllText(Journal));
            ProxySettings now = Access(null);
            // 用户或第三方已改动时，保留后来生效的设置。
            if (now.Flags == 3 && now.Server == lease.Server && now.Bypass == LocalBypass) Access(lease.Before);
            File.Delete(Journal);
        }
        public static void Guard(int port) {
            if (port<1 || port>65535) throw new ArgumentOutOfRangeException("port");
            Recover();
            ProxySettings before = Access(null);
            if ((before.Flags & 6)!=0) throw new InvalidOperationException("已有手动代理或 PAC，请先在 Windows 设置中确认。");
            string server = "127.0.0.1:"+port;
            Runtime.Write(Journal,Runtime.Json.Serialize(new Lease { Before=before, Server=server }));
            try {
                Access(new ProxySettings { Flags=3, Server=server, Bypass=LocalBypass });
                Console.WriteLine("READY"); Console.Out.Flush();
                // 即使托盘进程崩溃，管道关闭也会触发恢复。
                Console.In.ReadToEnd();
            } finally { Recover(); }
        }
    }
}
