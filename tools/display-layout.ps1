# Preserve physical display paths and modes around VDD installation or restart.
if (-not ('AndromonVddModeGuard' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class AndromonVddModeGuard {
    // Non-virtual-aware Win32 structures: PATH_INFO=72 bytes, MODE_INFO=64 bytes.
    private static byte[] Paths, Modes;
    private static uint PathCount, ModeCount;
    [DllImport("user32.dll")] private static extern int GetDisplayConfigBufferSizes(uint flags, out uint paths, out uint modes);
    [DllImport("user32.dll")] private static extern int QueryDisplayConfig(uint flags, ref uint paths, [Out] byte[] pathData, ref uint modes, [Out] byte[] modeData, IntPtr topology);
    [DllImport("user32.dll")] private static extern int SetDisplayConfig(uint paths, byte[] pathData, uint modes, byte[] modeData, uint flags);
    [DllImport("user32.dll")] private static extern int DisplayConfigGetDeviceInfo(byte[] packet);
    private static void ReadLayout(out byte[] paths, out byte[] modes, out uint count, out uint modeCount) {
        paths=null; modes=null; count=0; modeCount=0;
        for (int attempt=0; attempt<4; attempt++) {
            int error=GetDisplayConfigBufferSizes(2,out count,out modeCount);
            if (error!=0) throw new System.ComponentModel.Win32Exception(error);
            if (count==0 || count>64 || modeCount>256) throw new InvalidOperationException("Unexpected display layout size");
            paths=new byte[count*72]; modes=new byte[modeCount*64];
            error=QueryDisplayConfig(2,ref count,paths,ref modeCount,modes,IntPtr.Zero);
            if (error==122) continue;
            if (error!=0) throw new System.ComponentModel.Win32Exception(error);
            return;
        }
        throw new InvalidOperationException("Display layout is changing; retry the update later");
    }
    private static bool IsLegacyVdd(byte[] paths, int i) {
            byte[] packet=new byte[420];
            Buffer.BlockCopy(BitConverter.GetBytes(2u),0,packet,0,4);
            Buffer.BlockCopy(BitConverter.GetBytes(420u),0,packet,4,4);
            Buffer.BlockCopy(paths,i*72+20,packet,8,8);
            Buffer.BlockCopy(paths,i*72+28,packet,16,4);
            int error=DisplayConfigGetDeviceInfo(packet);
            if (error!=0) throw new System.ComponentModel.Win32Exception(error);
            string device=System.Text.Encoding.Unicode.GetString(packet,164,256);
            return device.IndexOf("DISPLAY#MTT1337#",StringComparison.OrdinalIgnoreCase)>=0;
    }
    private static bool ContainsVdd(byte[] paths, uint count) {
        for (int i=0; i<count; i++) if (IsLegacyVdd(paths,i)) return true;
        return false;
    }
    public static void CaptureLayout() {
        ReadLayout(out Paths,out Modes,out PathCount,out ModeCount);
        if (ContainsVdd(Paths,PathCount)) throw new InvalidOperationException("An existing VDD display is active; refusing to replace its layout");
    }
    // Migration explicitly retires MttVDD. Keep every other active path and its
    // original mode indices; do not capture the retiring adapter for restoration.
    public static void CapturePhysicalLayout() {
        byte[] allPaths; uint count;
        ReadLayout(out allPaths,out Modes,out count,out ModeCount);
        byte[] retained=new byte[count*72];
        PathCount=0;
        for (int i=0; i<count; i++) {
            if (IsLegacyVdd(allPaths,i)) continue;
            Buffer.BlockCopy(allPaths,i*72,retained,(int)PathCount*72,72);
            PathCount++;
        }
        if (PathCount==0) throw new InvalidOperationException("No non-legacy display is active; migration cannot preserve a usable desktop");
        Paths=new byte[PathCount*72];
        Buffer.BlockCopy(retained,0,Paths,0,Paths.Length);
    }
    public static bool HasActiveVdd() {
        byte[] paths,modes; uint count,modeCount;
        ReadLayout(out paths,out modes,out count,out modeCount);
        return ContainsVdd(paths,count);
    }
    public static void RestoreLayout() {
        DateTime deadline=DateTime.UtcNow.AddSeconds(12), stableSince=DateTime.MinValue;
        bool apply=true;
        do {
            if (apply) {
                int error=SetDisplayConfig(PathCount,Paths,ModeCount,Modes,0x60);
                if (error==0) error=SetDisplayConfig(PathCount,Paths,ModeCount,Modes,0xa0);
                if (error!=0) throw new System.ComponentModel.Win32Exception(error,"Restoring the original display layout failed");
            }
            System.Threading.Thread.Sleep(250);
            apply=HasActiveVdd();
            if (apply) stableSince=DateTime.MinValue;
            else {
                if (stableSince==DateTime.MinValue) stableSince=DateTime.UtcNow;
                if ((DateTime.UtcNow-stableSince).TotalSeconds>=3) return;
            }
        } while (DateTime.UtcNow<deadline);
        throw new InvalidOperationException("Display layout did not stabilize after restoring it");
    }
}
'@
}
