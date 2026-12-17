using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace Wayloom {
    // Windows 在托盘意外退出时收回该句柄，避免遗留占用本机端口的虚拟机。
    internal sealed class VmJob : IDisposable {
        readonly SafeFileHandle handle;

        [StructLayout(LayoutKind.Sequential)]
        struct Limits {
            public long ProcessTime, JobTime;
            public uint Flags;
            public UIntPtr MinWorkingSet, MaxWorkingSet;
            public uint Processes;
            public UIntPtr Affinity;
            public uint Priority, Scheduling;
        }
        [StructLayout(LayoutKind.Sequential)]
        struct Extended {
            public Limits Basic;
            public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes;
            public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
        }
        [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern SafeFileHandle CreateJobObject(IntPtr security,string name);
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool SetInformationJobObject(SafeFileHandle job,int info,ref Extended value,int size);
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool AssignProcessToJobObject(SafeFileHandle job,IntPtr process);

        internal VmJob() {
            handle=CreateJobObject(IntPtr.Zero,null);
            if(handle.IsInvalid) throw new Win32Exception();
            var value=new Extended { Basic=new Limits { Flags=0x2000 } };
            if(!SetInformationJobObject(handle,9,ref value,Marshal.SizeOf(typeof(Extended)))) {
                var error=new Win32Exception(); handle.Dispose(); throw error;
            }
        }
        internal void Attach(Process process) {
            if(!AssignProcessToJobObject(handle,process.Handle)) throw new Win32Exception();
        }
        public void Dispose() { handle.Dispose(); }
    }
}
