using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography.X509Certificates;

namespace LiveleekSetup {
    /// Windows calls the installer needs and .NET Framework does not wrap: the Explorer-style
    /// folder picker, Authenticode checks of Microsoft's installers, and shortcuts.
    internal static class Native {
        // ---- Folder picker (IFileOpenDialog with FOS_PICKFOLDERS) ----
        [ComImport, Guid("DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7")] class FileOpenDialogCom { }
        [ComImport, Guid("42f85136-db7e-439c-85f1-e4075d135fc8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IFileOpenDialog {
            [PreserveSig] int Show(IntPtr parent);
            void SetFileTypes(); void SetFileTypeIndex(); void GetFileTypeIndex(); void Advise(); void Unadvise();
            void SetOptions(uint options); void GetOptions(out uint options);
            void SetDefaultFolder(IShellItem item); void SetFolder(IShellItem item);
            void GetFolder(); void GetCurrentSelection();
            void SetFileName([MarshalAs(UnmanagedType.LPWStr)] string name); void GetFileName();
            void SetTitle([MarshalAs(UnmanagedType.LPWStr)] string title);
            void SetOkButtonLabel([MarshalAs(UnmanagedType.LPWStr)] string label);
            void SetFileNameLabel(); void GetResult(out IShellItem item);
        }
        [ComImport, Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IShellItem {
            void BindToHandler(); void GetParent();
            void GetDisplayName(uint type, [MarshalAs(UnmanagedType.LPWStr)] out string name);
        }
        [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
        static extern void SHCreateItemFromParsingName(string path, IntPtr bind, [MarshalAs(UnmanagedType.LPStruct)] Guid riid, out IShellItem item);

        const uint FOS_PICKFOLDERS = 0x20, FOS_FORCEFILESYSTEM = 0x40, FOS_PATHMUSTEXIST = 0x800;
        const uint SIGDN_FILESYSPATH = 0x80058000;

        /// A folder the player picks, or null when cancelled.
        internal static string PickFolder(IntPtr owner, string title, string start) {
            var dialog = (IFileOpenDialog)new FileOpenDialogCom();
            try {
                dialog.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
                dialog.SetTitle(title);
                string existing = start;
                while (!string.IsNullOrEmpty(existing) && !Directory.Exists(existing)) existing = Path.GetDirectoryName(existing);
                if (!string.IsNullOrEmpty(existing)) {
                    try {
                        SHCreateItemFromParsingName(existing, IntPtr.Zero, typeof(IShellItem).GUID, out IShellItem item);
                        dialog.SetFolder(item);
                    } catch (COMException) { } catch (ArgumentException) { }
                }
                if (dialog.Show(owner) != 0) return null;
                dialog.GetResult(out IShellItem result);
                result.GetDisplayName(SIGDN_FILESYSPATH, out string path);
                return path;
            } finally { Marshal.ReleaseComObject(dialog); }
        }

        // ---- Authenticode (WinVerifyTrust) ----
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct WinTrustFileInfo {
            public uint Size; public string Path; public IntPtr File; public IntPtr KnownSubject;
        }
        [StructLayout(LayoutKind.Sequential)]
        struct WinTrustData {
            public uint Size; public IntPtr Policy; public IntPtr SipData; public uint UiChoice; public uint RevocationChecks;
            public uint UnionChoice; public IntPtr FileInfo; public uint StateAction; public IntPtr StateData;
            public IntPtr UrlReference; public uint ProviderFlags; public uint UiContext; public IntPtr SignatureSettings;
        }
        [DllImport("wintrust.dll", CharSet = CharSet.Unicode)]
        static extern int WinVerifyTrust(IntPtr window, [MarshalAs(UnmanagedType.LPStruct)] Guid action, ref WinTrustData data);
        static readonly Guid GenericVerifyV2 = new Guid("00AAC56B-CD44-11d0-8CC2-00C04FC295EE");

        /// Whether `path` carries a valid Authenticode signature whose signer is Microsoft
        /// Corporation: what WebView2's and the VC++ runtime's installers are signed with.
        internal static bool SignedByMicrosoft(string path) {
            var info = new WinTrustFileInfo { Size = (uint)Marshal.SizeOf(typeof(WinTrustFileInfo)), Path = path };
            IntPtr infoPtr = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(WinTrustFileInfo)));
            try {
                Marshal.StructureToPtr(info, infoPtr, false);
                var data = new WinTrustData {
                    Size = (uint)Marshal.SizeOf(typeof(WinTrustData)),
                    UiChoice = 2,          // WTD_UI_NONE
                    RevocationChecks = 0,  // WTD_REVOKE_NONE
                    UnionChoice = 1,       // WTD_CHOICE_FILE
                    FileInfo = infoPtr,
                    StateAction = 0,
                    ProviderFlags = 0x10,  // WTD_REVOCATION_CHECK_NONE: works offline; the chain and signature are still checked
                };
                if (WinVerifyTrust(new IntPtr(-1), GenericVerifyV2, ref data) != 0) return false;
            } finally { Marshal.FreeHGlobal(infoPtr); }
            try {
                var signer = new X509Certificate2(X509Certificate.CreateFromSignedFile(path));
                return signer.Subject.IndexOf("O=Microsoft Corporation", StringComparison.Ordinal) >= 0;
            } catch (System.Security.Cryptography.CryptographicException) { return false; }
        }

        // ---- Shortcuts (WScript.Shell) ----
        internal static void Shortcut(string link, string target, string workingDirectory, string description) {
            Directory.CreateDirectory(Path.GetDirectoryName(link));
            Type shellType = Type.GetTypeFromProgID("WScript.Shell");
            object shell = Activator.CreateInstance(shellType);
            try {
                object shortcut = shellType.InvokeMember("CreateShortcut", System.Reflection.BindingFlags.InvokeMethod, null, shell, new object[] { link });
                try {
                    Type t = shortcut.GetType();
                    t.InvokeMember("TargetPath", System.Reflection.BindingFlags.SetProperty, null, shortcut, new object[] { target });
                    t.InvokeMember("WorkingDirectory", System.Reflection.BindingFlags.SetProperty, null, shortcut, new object[] { workingDirectory });
                    t.InvokeMember("IconLocation", System.Reflection.BindingFlags.SetProperty, null, shortcut, new object[] { target + ",0" });
                    t.InvokeMember("Description", System.Reflection.BindingFlags.SetProperty, null, shortcut, new object[] { description });
                    t.InvokeMember("Save", System.Reflection.BindingFlags.InvokeMethod, null, shortcut, null);
                } finally { Marshal.FinalReleaseComObject(shortcut); }
            } finally { Marshal.FinalReleaseComObject(shell); }
        }

        // ---- The scaling of the screen at a point (Windows 8.1 and later) ----
        [StructLayout(LayoutKind.Sequential)] struct Point32 { public int X, Y; }
        [DllImport("user32.dll")] static extern IntPtr MonitorFromPoint(Point32 at, uint otherwise);
        [DllImport("shcore.dll")] static extern int GetDpiForMonitor(IntPtr monitor, int type, out uint x, out uint y);
        internal static float DpiAt(System.Drawing.Point at) {
            try { if (GetDpiForMonitor(MonitorFromPoint(new Point32 { X = at.X, Y = at.Y }, 2), 0, out uint x, out uint _) == 0 && x > 0) return x; }
            catch (DllNotFoundException) { } catch (EntryPointNotFoundException) { }
            using (var g = System.Drawing.Graphics.FromHwnd(IntPtr.Zero)) return g.DpiX;
        }
        internal static System.Drawing.Rectangle RectAt(IntPtr rect) {
            return System.Drawing.Rectangle.FromLTRB(Marshal.ReadInt32(rect), Marshal.ReadInt32(rect, 4), Marshal.ReadInt32(rect, 8), Marshal.ReadInt32(rect, 12));
        }

        // ---- Window dragging for the borderless window ----
        [DllImport("user32.dll")] internal static extern bool ReleaseCapture();
        [DllImport("user32.dll")] internal static extern IntPtr SendMessage(IntPtr hWnd, int msg, IntPtr wParam, IntPtr lParam);
        internal const int WM_NCLBUTTONDOWN = 0xA1, HTCAPTION = 2;
    }
}
