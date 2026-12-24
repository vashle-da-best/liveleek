using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace Liveleek {
    internal sealed class HardwareInfo {
        public HardwareInfo() {}
        public AdapterInfo[] GPUs { get; set; }
        public int RamGiB { get; set; }
        public bool PagefileAutomatic { get; set; }
        public string HagsSetting { get; set; }
        public int WindowsBuild { get; set; }
    }
    internal sealed class AdapterInfo {
        public AdapterInfo() {}
        public string Name { get; set; }
        public int MiB { get; set; }
        public string Source { get; set; }
        /// NVIDIA's BAR1 (the CPU's window into the card's memory) by nvidia-smi; 0 if not known.
        public int Bar1MiB { get; set; }
        public override string ToString() { return Name+" · "+MiB+" MiB ("+Source+")"; }
    }
    internal sealed class SetupPlan {
        public int VramMiB { get; set; }
        public int HeadroomMiB { get; set; }
        public int CardMiB { get; set; }
        /// 0: "Automatic" (no --stream-budget: the runtime keeps the title's own budgets on cards of 10 GiB and more).
        public int StreamMiB { get; set; }
        public string StreamSetting { get { return StreamMiB>0 ? StreamMiB.ToString(CultureInfo.InvariantCulture) : "Automatic"; } }
        public string Console { get; set; }
        /// No value leaves the setting alone. Zero disables the RAM cache.
        public int? RamCacheMiB { get; set; }
        /// LARP_DSTORAGE_CACHE_GB to set (0: leave it as it is).
        public int DiskCacheGB { get; set; }
    }
    /// What `larp.exe gpu-caps` says of the GPU a run would use (runtime 1.2.47 and later).
    internal sealed class GpuCaps {
        public string Adapter;
        public int Vendor;
        public int VramMiB;
        /// D3D12 GPU upload heaps: Resizable BAR on a Windows and driver that expose it.
        public bool GpuUpload;
        /// NVIDIA's CPU-visible memory window, if NVAPI answered.
        public int? Bar1MiB;
        public bool Nvidia { get { return Vendor==0x10de; } }
    }
    /// The runtime switches Resizable BAR calls for, decided from [`GpuCaps`].
    internal sealed class RebarChoice {
        /// LARP_REBAR_FED_HEAP: "1", or null to leave it unset.
        public string FedHeap;
        /// LARP_CVV: "1", or null to leave the user's value as it is.
        public string Cvv;
        public string Summary;
    }

    internal sealed partial class Launcher {
        const string FedHeapKey="LARP_REBAR_FED_HEAP";
        const string CvvKey="LARP_CVV";
        /// The decoded-data caches (runtime 1.2.52.tanuki): zlib-only results in RAM, BCPack results on disk.
        const string RamCacheKey="LARP_DSTORAGE_RAM_CACHE_MB";
        const string DiskCacheKey="LARP_DSTORAGE_CACHE_GB";
        /// The disk cache's cap Auto setup sets where none is set (the runtime's own default is 256 GB).
        const int DiskCacheAutoGB=10;

        /// Keep room for first use PSOs and other process allocations. Auto setup
        /// samples Windows commit once and rounds down to a supported cache tier.
        static int? RamCacheFor(int ramGiB, ulong? commitMiB) {
            if(ramGiB<=0 || !commitMiB.HasValue) return null;
            const ulong reserveMiB=4096;
            ulong spare=commitMiB.Value>reserveMiB ? commitMiB.Value-reserveMiB : 0;
            int wanted=ramGiB>=64 ? 4096 : ramGiB>=32 ? 2048 : ramGiB>=16 ? 1024 : 512;
            foreach(int tier in new[]{4096,2048,1024,512}) {
                if(tier<=wanted && (ulong)tier<=spare/4) return tier;
            }
            return 0;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct MemoryStatusEx {
            public uint Length, MemoryLoad;
            public ulong TotalPhys, AvailPhys, TotalPageFile, AvailPageFile, TotalVirtual, AvailVirtual, AvailExtendedVirtual;
        }
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool GlobalMemoryStatusEx(ref MemoryStatusEx status);

        /// Installed memory in GiB as Windows reports it (0 if it cannot be asked), for when
        /// hardware detection gave none.
        [StructLayout(LayoutKind.Sequential)]
        struct PerformanceInformation {
            public uint Size;
            public UIntPtr CommitTotal, CommitLimit, CommitPeak, PhysicalTotal, PhysicalAvailable,
                SystemCache, KernelTotal, KernelPaged, KernelNonpaged, PageSize;
            public uint HandleCount, ProcessCount, ThreadCount;
        }

        [DllImport("kernel32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        static extern bool K32GetPerformanceInfo(out PerformanceInformation info, uint size);

        static ulong? SystemCommitHeadroomMiB() {
            PerformanceInformation info;
            if(!K32GetPerformanceInfo(out info,(uint)Marshal.SizeOf(typeof(PerformanceInformation)))) return null;
            ulong limit=info.CommitLimit.ToUInt64(), total=info.CommitTotal.ToUInt64(), page=info.PageSize.ToUInt64();
            if(limit==0 || page==0) return null;
            return limit>total ? ((limit-total)*page)>>20 : 0;
        }

        static MemoryStatusEx? SystemMemory() {
            var status=new MemoryStatusEx { Length=(uint)Marshal.SizeOf(typeof(MemoryStatusEx)) };
            return GlobalMemoryStatusEx(ref status) ? (MemoryStatusEx?)status : null;
        }

        /// A profile switch's value, or `fallback` if it is not set.
        string SwitchOr(string key,string fallback) {
            string v;
            return profile.Advanced.TryGetValue(key,out v) && !String.IsNullOrWhiteSpace(v) ? v.Trim() : fallback;
        }
        /// Sets a profile switch, or removes it for null (the runtime's default).
        void SetSwitch(string key,string value) {
            if(value==null) profile.Advanced.Remove(key); else profile.Advanced[key]=value;
        }

        /// The disk cache's folder (`dstorage` in the cache folder) and its size in bytes.
        string DiskCacheDir() { return Path.Combine(install.Cache(profile),"dstorage"); }
        long DiskCacheBytes() {
            long bytes=0;
            try {
                foreach(string name in new[]{"data.bin","index.bin"}) {
                    string p=Path.Combine(DiskCacheDir(),name);
                    if(File.Exists(p)) bytes+=new FileInfo(p).Length;
                }
            } catch(IOException) {} catch(UnauthorizedAccessException) {}
            return bytes;
        }
        string DiskCacheLine() {
            return "On disk now: "+(DiskCacheBytes()/1073741824.0).ToString("0.0",CultureInfo.InvariantCulture)+
                " GB of decoded textures, kept between sessions ("+DiskCacheDir()+").";
        }
        /// Deletes the disk cache's two files, asked first; never while the game runs (it holds them).
        void ClearDiskCache(Label state) {
            if(Running) { message.Text="Close the game first: it is using the disk cache."; return; }
            long bytes=DiskCacheBytes();
            if(bytes==0) { message.Text="The disk cache is already empty."; state.Text=DiskCacheLine(); return; }
            string ask="Delete the disk cache ("+(bytes/1073741824.0).ToString("0.0",CultureInfo.InvariantCulture)+" GB)?"+Environment.NewLine+Environment.NewLine+
                "It holds decoded textures only; the game makes them again as it needs them (the first sessions after decode a little more). This cannot be undone.";
            if(MessageBox.Show(DialogOwner,ask,"Clear disk cache",MessageBoxButtons.OKCancel,MessageBoxIcon.Warning)!=DialogResult.OK) return;
            foreach(string name in new[]{"data.bin","index.bin"}) {
                string p=Path.Combine(DiskCacheDir(),name);
                if(File.Exists(p)) File.Delete(p);
            }
            state.Text=DiskCacheLine();
            message.Text="Disk cache cleared.";
        }

        string SetupScript(string action,string arguments="") {
            // Bypass for this one run of the launcher's own script: copied from another PC or
            // unzipped from a download, its files are marked as from the internet, and RemoteSigned
            // refused the unsigned script ("is not digitally signed"). The system policy is unchanged.
            return "-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "+
                Install.Quote(Path.Combine(install.Root,"SystemSetup.ps1"))+" -Action "+action+" "+arguments;
        }
        /// Windows PowerShell by its full path (a PATH without System32's folder, or with another
        /// powershell.exe ahead of it, must not decide which one runs).
        static string PowerShellPath() {
            string full=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System),"WindowsPowerShell","v1.0","powershell.exe");
            return File.Exists(full) ? full : "powershell.exe";
        }
        string RunSetup(string action,string arguments="") {
            if(!File.Exists(Path.Combine(install.Root,"SystemSetup.ps1")))
                throw new FileNotFoundException("SystemSetup.ps1 is missing from the Liveleek folder; reinstall or repair the update.");
            var info=new ProcessStartInfo(PowerShellPath(),SetupScript(action,arguments)) {
                UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true
            };
            string temp=install.Temp(profile); Directory.CreateDirectory(temp);
            info.EnvironmentVariables["TEMP"]=temp; info.EnvironmentVariables["TMP"]=temp;
            Process process;
            try { process=Process.Start(info); }
            catch(System.ComponentModel.Win32Exception error) { throw new InvalidOperationException("Windows PowerShell could not be started ("+error.Message+")."); }
            using(process) {
                var output=process.StandardOutput.ReadToEndAsync();
                var error=process.StandardError.ReadToEndAsync();
                // Driver tools and WMI can be slow on a busy PC; the script bounds each of them itself.
                if(!process.WaitForExit(90000)) { try { process.Kill(); } catch(InvalidOperationException) {} throw new TimeoutException("Hardware detection did not finish within 90 seconds."); }
                if(process.ExitCode!=0) throw new InvalidOperationException(error.Result.Trim().Length!=0 ? error.Result.Trim() : output.Result.Trim());
                return output.Result.Trim();
            }
        }
        /// The last line of `text` that is a JSON object: a profile script or a tool may print
        /// warnings or a banner ahead of it.
        static string JsonLine(string text) {
            foreach(string line in (text ?? "").Split('\n').Reverse()) {
                string s=line.Trim().TrimStart('﻿');
                if(s.StartsWith("{",StringComparison.Ordinal) && s.EndsWith("}",StringComparison.Ordinal)) return s;
            }
            throw new InvalidDataException("No result was found in the output"+((text ?? "").Trim().Length==0 ? "." : ": "+Shorten(text.Trim(),300)));
        }
        static string Shorten(string s,int most) { return s.Length<=most ? s : s.Substring(0,most)+"…"; }
        /// larp.exe with `arguments`, its output (or its error) as text.
        string RunRuntime(string arguments) {
            var info=new ProcessStartInfo(install.Runtime,arguments) {
                UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true,
                WorkingDirectory=Path.GetDirectoryName(install.Runtime)
            };
            using(var process=Process.Start(info)) {
                var output=process.StandardOutput.ReadToEndAsync();
                var error=process.StandardError.ReadToEndAsync();
                if(!process.WaitForExit(30000)) { process.Kill(); throw new TimeoutException("larp.exe did not respond within 30 seconds."); }
                string text=(output.Result.Trim()+Environment.NewLine+error.Result.Trim()).Trim();
                if(process.ExitCode!=0 && text.Length==0) text="larp.exe exited with code "+process.ExitCode+".";
                return text;
            }
        }
        /// `larp.exe gpu-caps`: the GPU a run would use, as the runtime itself sees it (the same
        /// adapter choice and Direct3D runtime as a game start). Its log goes to stderr; its answer
        /// is the one JSON line on stdout.
        GpuCaps ReadGpuCaps() {
            if(!File.Exists(install.Runtime)) throw new FileNotFoundException("bin\\larp.exe is missing.");
            var info=new ProcessStartInfo(install.Runtime,"gpu-caps") {
                UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true,
                WorkingDirectory=Path.GetDirectoryName(install.Runtime)
            };
            info.EnvironmentVariables["LARP_LOG"]="warn";
            using(var process=Process.Start(info)) {
                var output=process.StandardOutput.ReadToEndAsync();
                var error=process.StandardError.ReadToEndAsync();
                if(!process.WaitForExit(30000)) { try { process.Kill(); } catch(InvalidOperationException) {} throw new TimeoutException("larp.exe gpu-caps did not answer within 30 seconds."); }
                string text=output.Result;
                if(text.Trim().Length==0) {
                    string why=error.Result.Trim();
                    // A runtime before 1.2.47 has no such command (clap names it unrecognized).
                    if(why.IndexOf("gpu-caps",StringComparison.OrdinalIgnoreCase)>=0 || why.IndexOf("unrecognized",StringComparison.OrdinalIgnoreCase)>=0)
                        throw new NotSupportedException("This LARP runtime cannot report GPU features (needs 1.2.47 or later).");
                    throw new InvalidOperationException(why.Length!=0 ? Shorten(why,300) : "larp.exe gpu-caps exited with code "+process.ExitCode+".");
                }
                var values=new JsonCodec().Deserialize<Dictionary<string,object>>(JsonLine(text));
                object value;
                if(values.TryGetValue("error",out value)) throw new InvalidOperationException("No Direct3D 12 device: "+value);
                Func<string,int> number=key=>values.TryGetValue(key,out value) && value!=null ? Convert.ToInt32(value,CultureInfo.InvariantCulture) : 0;
                return new GpuCaps {
                    Adapter=values.TryGetValue("adapter",out value) ? Convert.ToString(value,CultureInfo.InvariantCulture) : "",
                    Vendor=number("vendor"),
                    VramMiB=number("vram_mb"),
                    GpuUpload=values.TryGetValue("gpu_upload",out value) && value is bool && (bool)value,
                    Bar1MiB=values.TryGetValue("bar1_mb",out value) && value!=null ? (int?)Convert.ToInt32(value,CultureInfo.InvariantCulture) : null,
                };
            }
        }
        HardwareInfo Inspect() {
            return new JsonCodec().Deserialize<HardwareInfo>(JsonLine(RunSetup("Inspect")));
        }
        /// The starting profile for `vram` MiB of dedicated memory (formerly SystemSetup.ps1's Plan,
        /// which stays for scripts): 1648 MiB held back for Windows and other programs, Series S
        /// below 10 GiB. The stream budget is lowered (2500) only below 10 GiB; from 10 GiB it is
        /// Automatic, as the runtime's own rule (`larp_gpu::pager` auto_category_target): a fixed
        /// 3000 there cut the title's ten streaming categories to 48% and left faces and the phone
        /// screen unloaded in busy places (1.2.47 and earlier).
        static SetupPlan PlanFor(int vram) {
            if(vram<4096) throw new InvalidOperationException("Enter at least 4 GiB of dedicated VRAM to calculate a starting profile.");
            const int reserved=1648;
            return new SetupPlan { VramMiB=vram, HeadroomMiB=reserved, CardMiB=vram-reserved,
                StreamMiB=vram<10240 ? 2500 : 0, Console=vram<10240 ? "series-s" : "series-x" };
        }
        /// The adapter a run uses, among those detected: the one the runtime named, else the one
        /// with the most dedicated memory (a desktop's card over an integrated GPU).
        static AdapterInfo PickAdapter(IEnumerable<AdapterInfo> adapters,GpuCaps caps) {
            var list=(adapters ?? new AdapterInfo[0]).Where(a=>a!=null && a.MiB>0).ToList();
            if(caps!=null && !String.IsNullOrEmpty(caps.Adapter)) {
                var named=list.Where(a=>String.Equals((a.Name ?? "").Trim(),caps.Adapter.Trim(),StringComparison.OrdinalIgnoreCase))
                    .OrderByDescending(a=>a.Source=="NVIDIA SMI").FirstOrDefault();
                if(named!=null) return named;
            }
            return caps!=null && !String.IsNullOrWhiteSpace(caps.Adapter) ? null :
                list.OrderByDescending(a=>a.MiB).FirstOrDefault();
        }
        /// Resizable BAR's switches: with D3D12 GPU upload heaps, the graphics heap in card memory the
        /// CPU writes (LARP_REBAR_FED_HEAP); without them, on NVIDIA with a BAR1 over 256 MiB (an
        /// older Windows or an RTX 20), NVAPI's CPU-visible memory (LARP_CVV); else neither.
        static RebarChoice ChooseRebar(GpuCaps caps,int smiBar1MiB) {
            if(caps.GpuUpload)
                return new RebarChoice { FedHeap="1", Summary="Resizable BAR in use (D3D12 GPU upload heaps): direct graphics-heap writes on." };
            int bar1=caps.Bar1MiB ?? smiBar1MiB;
            if(caps.Nvidia && bar1>256)
                return new RebarChoice { Cvv="1", Summary="Resizable BAR on ("+bar1+" MiB BAR1), but Windows or the driver has no GPU upload heaps: NVAPI CPU-visible memory on." };
            return new RebarChoice { Summary=caps.Nvidia && bar1>0
                ? "Resizable BAR is off (BAR1 "+bar1+" MiB). Turn it on in the BIOS (with Above 4G Decoding) to use it."
                : "No Resizable BAR support reported for this GPU: nothing to turn on." };
        }
        /// What applying `plan` and `rebar` would change in the profile, one line each; empty if nothing.
        List<string> SetupChanges(SetupPlan plan,RebarChoice rebar) {
            var changes=new List<string>();
            string card=plan.CardMiB.ToString(CultureInfo.InvariantCulture), stream=plan.StreamSetting;
            if(profile.Console!=plan.Console) changes.Add("Console profile: "+ConsoleName(profile.Console)+" → "+ConsoleName(plan.Console));
            if(profile.CardBudget!=card) changes.Add("Card memory budget: "+profile.CardBudget+" → "+card+" MiB");
            if(profile.StreamBudget!=stream) changes.Add("Streaming budget: "+profile.StreamBudget+" → "+stream+(plan.StreamMiB>0 ? " MiB" : ""));
            string ram=SwitchOr(RamCacheKey,null), disk=SwitchOr(DiskCacheKey,null);
            if(plan.RamCacheMiB.HasValue && ram!=plan.RamCacheMiB.Value.ToString(CultureInfo.InvariantCulture))
                changes.Add("RAM cache for decoded data: "+(ram ?? "default (1024)")+" → "+plan.RamCacheMiB+" MiB");
            if(plan.DiskCacheGB>0 && disk!=plan.DiskCacheGB.ToString(CultureInfo.InvariantCulture))
                changes.Add("Disk cache cap: "+(disk ?? "default (256)")+" → "+plan.DiskCacheGB+" GB");
            if(rebar!=null) {
                string fed; profile.Advanced.TryGetValue(FedHeapKey,out fed);
                if(rebar.FedHeap!=null && fed!=rebar.FedHeap) changes.Add(FedHeapKey+" = "+rebar.FedHeap+" (Resizable BAR graphics heap)");
                if(rebar.FedHeap==null && fed=="1") changes.Add(FedHeapKey+" removed (no GPU upload heaps on this PC)");
                string cvv; profile.Advanced.TryGetValue(CvvKey,out cvv);
                if(rebar.Cvv!=null && cvv!=rebar.Cvv) changes.Add(CvvKey+" = "+rebar.Cvv+" (NVAPI CPU-visible memory)");
            }
            return changes;
        }
        void ApplySetup(SetupPlan plan,RebarChoice rebar) {
            profile.Console=plan.Console;
            profile.CardBudget=plan.CardMiB.ToString(CultureInfo.InvariantCulture);
            profile.StreamBudget=plan.StreamSetting;
            if(plan.RamCacheMiB.HasValue) SetSwitch(RamCacheKey,plan.RamCacheMiB.Value.ToString(CultureInfo.InvariantCulture));
            if(plan.DiskCacheGB>0) SetSwitch(DiskCacheKey,plan.DiskCacheGB.ToString(CultureInfo.InvariantCulture));
            if(rebar!=null) {
                if(rebar.FedHeap!=null) profile.Advanced[FedHeapKey]=rebar.FedHeap;
                else { string fed; if(profile.Advanced.TryGetValue(FedHeapKey,out fed) && fed=="1") profile.Advanced.Remove(FedHeapKey); }
                if(rebar.Cvv!=null) profile.Advanced[CvvKey]=rebar.Cvv;
            }
            Save();
        }
        void NvidiaSetup(string action,int megabytes) {
            string operation=action=="ApplyNvidia"
                ? "Set the NVIDIA shader heap profile for larp.exe to "+megabytes+" MiB?"
                : "Remove the NVIDIA shader heap override for larp.exe?";
            if(MessageBox.Show(DialogOwner,operation,"NVIDIA driver profile",MessageBoxButtons.OKCancel,MessageBoxIcon.Question)!=DialogResult.OK) return;
            // larp.exe's own driver-profile command, elevated (the driver's profiles need admin);
            // run directly, not through PowerShell, so no script policy is involved.
            var cmd=new ProcessStartInfo(install.Runtime,action=="ApplyNvidia" ? "nv-profile --mb "+megabytes : "nv-profile --remove") {
                UseShellExecute=true, Verb="runas", WindowStyle=ProcessWindowStyle.Hidden,
                WorkingDirectory=Path.GetDirectoryName(install.Runtime)
            };
            Process process;
            try { process=Process.Start(cmd); }
            catch(System.ComponentModel.Win32Exception error) {
                if(error.NativeErrorCode!=1223) throw;
                message.Text="The driver profile was not changed: administrator approval was declined."; return;
            }
            if(process==null) throw new InvalidOperationException("Could not start the driver profile command.");
            message.Text="Changing the NVIDIA driver profile…";
            Task.Run(()=>{ process.WaitForExit(60000); return process.HasExited ? process.ExitCode : -1; }).ContinueWith(t=>{
                process.Dispose();
                if(IsDisposed) return;
                BeginInvoke(new Action(()=>{
                    message.Text=t.Result==0
                        ? (action=="ApplyNvidia" ? "NVIDIA shader heap set to "+megabytes+" MiB for larp.exe." : "NVIDIA shader heap override removed.")
                        : "The NVIDIA driver profile command failed (exit code "+t.Result+"). Read driver setting shows the current state.";
                }));
            });
        }
        static string ShortcutPath() {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),"Liveleek.lnk");
        }
        static string ShortcutState() {
            return File.Exists(ShortcutPath()) ? "A Liveleek shortcut is on your desktop." : "Adds Liveleek to your desktop.";
        }
        /// A desktop shortcut to this Liveleek.exe, in its folder, with its icon (Windows Script
        /// Host's shell, present on every Windows; replaces an older one).
        static void CreateDesktopShortcut() {
            var shellType=Type.GetTypeFromProgID("WScript.Shell");
            if(shellType==null) throw new InvalidOperationException("Windows Script Host is not available, so the shortcut could not be made.");
            object shell=Activator.CreateInstance(shellType);
            try {
                object link=shellType.InvokeMember("CreateShortcut",System.Reflection.BindingFlags.InvokeMethod,null,shell,new object[]{ShortcutPath()});
                var linkType=link.GetType();
                Action<string,object> set=(name,value)=>linkType.InvokeMember(name,System.Reflection.BindingFlags.SetProperty,null,link,new[]{value});
                string exe=Application.ExecutablePath;
                set("TargetPath",exe);
                set("WorkingDirectory",Path.GetDirectoryName(exe));
                set("IconLocation",exe+",0");
                set("Description","Liveleek launcher");
                linkType.InvokeMember("Save",System.Reflection.BindingFlags.InvokeMethod,null,link,null);
                System.Runtime.InteropServices.Marshal.FinalReleaseComObject(link);
            } finally { System.Runtime.InteropServices.Marshal.FinalReleaseComObject(shell); }
        }
        static string HardwareLine(HardwareInfo info) {
            if(info==null) return "";
            return (info.RamGiB>0 ? info.RamGiB+" GiB RAM · Page file "+(info.PagefileAutomatic?"automatic":"manual") : "System memory details unavailable")+
                " · HAGS "+(info.HagsSetting ?? "unknown")+(info.WindowsBuild>0 ? " · Windows build "+info.WindowsBuild : "");
        }

        Control Setup() {
            var layout=new TableLayoutPanel { Dock=DockStyle.Fill, ColumnCount=1, RowCount=2 };
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute,53));
            layout.RowStyles.Add(new RowStyle(SizeType.Percent,100));
            var choices=new FlowLayoutPanel { Dock=DockStyle.Fill, WrapContents=false, Padding=new Padding(0,1,0,7) };
            var content=new Panel { Dock=DockStyle.Fill, BackColor=Theme.Base };
            var actions=new Dictionary<string,Func<Control>> {
                {"Hardware Wizard",HardwareWizardView},{"Manual & Tools",ManualSetupView}
            };
            Action<string> select=name=>{
                while(content.Controls.Count>0) content.Controls[0].Dispose();
                var tab=actions[name](); tab.Dock=DockStyle.Fill; content.Controls.Add(tab); FitNow(tab);
                foreach(PillButton button in choices.Controls) { button.Selected=button.Text==name; button.Invalidate(); }
            };
            foreach(string name in actions.Keys) {
                string selected=name;
                var button=Action(name,()=>select(selected)); button.Navigation=true; button.TabNavigation=true; button.AutoSize=false; button.MinimumSize=Size.Empty;
                button.Font=Theme.Font(8.25f,true); button.Width=name=="Hardware Wizard"?148:132;
                button.Height=36; button.Margin=new Padding(0,0,7,0);
                choices.Controls.Add(button);
            }
            choices.Paint+=(s,e)=> { using(var p=new Pen(Theme.Line)) e.Graphics.DrawLine(p,0,choices.Height-1,choices.Width,choices.Height-1); };
            layout.Controls.Add(choices,0,0); layout.Controls.Add(content,0,1);
            select("Hardware Wizard");
            return Page("Setup","Guided hardware optimization wizard, plus manual VRAM, ReBAR, cache, and NVIDIA driver tools.",layout);
        }

        Control ManualSetupView() {
            var t=Rows(); Columns(t);
            bool busy=false;
            // Automatic setup: every step below at once, confirmed before anything is saved.
            var autoState=Label("Detects your GPU and Resizable BAR, then sets memory budgets, the console profile and the matching LARP switches. Shows every change before saving.",10,false,Theme.Muted);
            autoState.MinimumSize=new Size(0,58);
            var auto=Action("Auto setup",async ()=>{
                if(busy) return;
                busy=true;
                try {
                    autoState.Text="Asking the runtime about your GPU…";
                    GpuCaps caps=null; string capsWhy=null;
                    try { caps=await Task.Run(()=>ReadGpuCaps()); }
                    catch(Exception error) { capsWhy=error.GetBaseException().Message; }
                    if(autoState.IsDisposed) return;
                    autoState.Text="Detecting hardware…";
                    HardwareInfo info=null; string infoWhy=null;
                    try { info=await Task.Run(()=>Inspect()); }
                    catch(Exception error) { infoWhy=error.GetBaseException().Message; }
                    if(autoState.IsDisposed) return;
                    var adapter=PickAdapter(info!=null ? info.GPUs : null,caps);
                    // Size the profile for the same DXGI adapter the runtime will use.
                    int vram=caps!=null && caps.VramMiB>0 ? caps.VramMiB : adapter!=null ? adapter.MiB : 0;
                    if(vram<=0) {
                        autoState.Text="Could not find your GPU's memory. "+(capsWhy ?? "")+" "+(infoWhy ?? "")+" Enter VRAM below and use Preview.";
                        return;
                    }
                    var plan=PlanFor(vram);
                    // The decoded-data caches: the RAM cache from the PC's memory; a cap on the disk
                    // cache where none is set (its default, 256 GB, can fill a drive).
                    var memory=SystemMemory();
                    int ramGiB=info!=null && info.RamGiB>0 ? info.RamGiB :
                        memory.HasValue ? (int)Math.Round(memory.Value.TotalPhys/1073741824.0) : 0;
                    ulong? commitMiB=SystemCommitHeadroomMiB();
                    plan.RamCacheMiB=RamCacheFor(ramGiB,commitMiB);
                    if(SwitchOr(DiskCacheKey,null)==null) plan.DiskCacheGB=DiskCacheAutoGB;
                    var rebar=caps!=null ? ChooseRebar(caps,adapter!=null ? adapter.Bar1MiB : 0) : null;
                    var changes=SetupChanges(plan,rebar);
                    string gpu=caps!=null && !String.IsNullOrEmpty(caps.Adapter) ? caps.Adapter : adapter!=null ? adapter.Name : "your GPU";
                    var notes=new List<string>();
                    notes.Add(gpu+" · "+vram+" MiB"+(ramGiB>0 ? " · "+ramGiB+" GiB RAM" : ""));
                    if(commitMiB.HasValue)
                        notes.Add("Windows commit headroom: "+commitMiB.Value+" MiB at setup time.");
                    notes.Add(rebar!=null ? rebar.Summary : "Resizable BAR not checked: "+capsWhy);
                    if(infoWhy!=null) notes.Add("Windows hardware details unavailable ("+Shorten(infoWhy,160)+"); the runtime's figures were used.");
                    string hardware=HardwareLine(info);
                    if(changes.Count==0) {
                        autoState.Text=String.Join(Environment.NewLine,notes)+Environment.NewLine+"Your profile already matches: nothing to change.";
                        if(hardware.Length!=0) message.Text=hardware;
                        return;
                    }
                    string ask=String.Join(Environment.NewLine,notes)+Environment.NewLine+Environment.NewLine+
                        "Liveleek will change:"+Environment.NewLine+"  • "+String.Join(Environment.NewLine+"  • ",changes)+Environment.NewLine+Environment.NewLine+
                        "Your previous profile is kept as liveleek.json.bak.";
                    if(MessageBox.Show(DialogOwner,ask,"Auto setup",MessageBoxButtons.OKCancel,MessageBoxIcon.Question)!=DialogResult.OK) {
                        autoState.Text="Auto setup cancelled: nothing was changed.";
                        return;
                    }
                    Apply(()=>ApplySetup(plan,rebar));
                    autoState.Text=String.Join(Environment.NewLine,notes)+Environment.NewLine+"Saved: "+String.Join("; ",changes)+".";
                    if(hardware.Length!=0) message.Text=hardware;
                } catch(Exception error) {
                    if(!autoState.IsDisposed) autoState.Text="Auto setup failed: "+error.GetBaseException().Message;
                } finally { busy=false; }
            },true);
            WideRow(t,"Automatic setup",autoState,auto);

            // Resizable BAR on its own: what the runtime reports, and its switches alone.
            var rebarState=Label("Checks Resizable BAR the way the game will (larp.exe gpu-caps).",10,false,Theme.Muted);
            rebarState.MinimumSize=new Size(0,40);
            RebarChoice rebarFound=null;
            var useRebar=Action("Use these",()=>Apply(()=>{
                if(rebarFound==null) { message.Text="Check Resizable BAR first."; return; }
                string fed;
                profile.Advanced.TryGetValue(FedHeapKey,out fed);
                if(rebarFound.FedHeap!=null) profile.Advanced[FedHeapKey]=rebarFound.FedHeap;
                else if(fed=="1") profile.Advanced.Remove(FedHeapKey);
                if(rebarFound.Cvv!=null) profile.Advanced[CvvKey]=rebarFound.Cvv;
                Save();
                message.Text="Resizable BAR switches saved"+(rebarFound.FedHeap!=null ? ": "+FedHeapKey+"=1." : rebarFound.Cvv!=null ? ": "+CvvKey+"=1." : ": none needed.");
            }));
            useRebar.Enabled=false;
            var check=Action("Check",async ()=>{
                try {
                    rebarState.Text="Asking the runtime…";
                    var caps=await Task.Run(()=>ReadGpuCaps());
                    if(rebarState.IsDisposed) return;
                    rebarFound=ChooseRebar(caps,0);
                    rebarState.Text=caps.Adapter+" · "+(caps.GpuUpload ? "GPU upload heaps: yes" : "GPU upload heaps: no")+
                        (caps.Bar1MiB.HasValue ? " · BAR1 "+caps.Bar1MiB.Value+" MiB" : "")+Environment.NewLine+rebarFound.Summary;
                    useRebar.Enabled=rebarFound.FedHeap!=null || rebarFound.Cvv!=null;
                } catch(Exception error) { if(!rebarState.IsDisposed) rebarState.Text=error.GetBaseException().Message; }
            });
            WideRow(t,"Resizable BAR",rebarState,Buttons(check,useRebar));

            // Step by step, as before.
            var adapters=new DarkCombo { DropDownStyle=ComboBoxStyle.DropDownList, BackColor=Theme.Input, ForeColor=Theme.Text, FlatStyle=FlatStyle.Flat };
            adapters.Items.Add("Detect hardware or enter VRAM below"); adapters.SelectedIndex=0;
            var manual=new DarkCombo { DropDownStyle=ComboBoxStyle.DropDown, Font=Theme.Font(8.75f),
                AccessibleName="VRAM (MiB)", AccessibleDescription="Select a preset or type dedicated VRAM in MiB." };
            manual.Items.AddRange(new object[]{"4096","6144","8192","10240","12288","16384","20480","24576","32768","49152"});
            manual.Text="0";
            var recommendation=Label("Enter dedicated VRAM or detect your GPU.",10,false,Theme.Muted);
            recommendation.MinimumSize=new Size(0,80);
            SetupPlan selected=null;
            var apply=Action("Apply profile",()=>Apply(()=>{
                if(selected==null) return;
                ApplySetup(selected,null);
                message.Text="Memory budgets and "+ConsoleName(profile.Console)+" saved.";
            }),true);
            apply.Enabled=false;
            var inspect=Action("Detect hardware",async ()=>{
                try {
                    adapters.Items.Clear();
                    var info=await Task.Run(()=>Inspect());
                    if(adapters.IsDisposed) return;
                    var found=(info.GPUs ?? new AdapterInfo[0]).Where(a=>a!=null).ToArray();
                    adapters.Items.AddRange(found.Cast<object>().ToArray());
                    if(found.Length==0) { adapters.Items.Add("Manual VRAM entry"); adapters.SelectedIndex=0; }
                    // The card a run would use: the largest, where there are several (an integrated GPU beside it).
                    else adapters.SelectedItem=PickAdapter(found,null) ?? found[0];
                    message.Text=HardwareLine(info)+(found.Length==0 ? " · Enter VRAM manually" : "");
                } catch(Exception error) {
                    if(adapters.IsDisposed) return;
                    if(adapters.Items.Count==0) { adapters.Items.Add("Manual VRAM entry"); adapters.SelectedIndex=0; }
                    message.Text="Hardware detection failed: "+error.GetBaseException().Message+" Enter VRAM manually, or use Auto setup (it can use the runtime's figures).";
                }
            });
            adapters.SelectedIndexChanged+=(s,e)=> {
                var adapter=adapters.SelectedItem as AdapterInfo;
                if(adapter!=null) manual.Text=adapter.MiB.ToString(System.Globalization.CultureInfo.InvariantCulture);
            };
            manual.TextChanged+=(s,e)=> {
                selected=null; apply.Enabled=false;
                recommendation.Text="Select a VRAM preset or type a value in MiB, then choose Preview.";
            };
            var preview=Action("Preview",()=>{
                try {
                    int vram;
                    if(!Int32.TryParse(manual.Text.Trim(),out vram) || vram<1 || vram>131072)
                        throw new ArgumentOutOfRangeException("VRAM","Select a preset or enter 1–131,072 MiB of dedicated VRAM.");
                    selected=PlanFor(vram);
                    recommendation.Text=ConsoleName(selected.Console)+" · "+selected.CardMiB+" MiB card budget"+
                        Environment.NewLine+(selected.StreamMiB>0 ? selected.StreamMiB+" MiB streaming" : "Automatic streaming")+" · "+selected.HeadroomMiB+" MiB reserved";
                    apply.Enabled=true;
                } catch(Exception error) { message.Text=error.GetBaseException().Message; }
            });
            Row(t,"Graphics adapter",adapters,inspect);
            Row(t,"VRAM (MiB)",manual,preview);
            WideRow(t,"Suggested settings",recommendation,apply);
            // The decoded-data caches.
            var diskState=Label(DiskCacheLine(),10,false,Theme.Muted);
            diskState.MinimumSize=new Size(0,40);
            WideRow(t,"Disk cache",diskState,Action("Clear disk cache",()=>Apply(()=>ClearDiskCache(diskState))));
            Row(t,"Disk cache cap (GB)",Choice(SwitchOr(DiskCacheKey,"Default (256)"),new[]{"Default (256)","5","10","20","40","80"},
                v=>SetSwitch(DiskCacheKey,v.StartsWith("Default",StringComparison.Ordinal) ? null : v)));
            string ramNow=SwitchOr(RamCacheKey,"Default (1024)");
            WideRow(t,"RAM cache (MiB)",Choice(ramNow=="0" ? "Off" : ramNow,new[]{"Off","512","Default (1024)","2048","4096","8192"},
                v=>SetSwitch(RamCacheKey,v=="Off" ? "0" : v.StartsWith("Default",StringComparison.Ordinal) ? null : v)),
                Label("Decoded game data kept in memory; takes effect at the next start.",9,false,Theme.Muted));
            var heap=new DarkCombo { DropDownStyle=ComboBoxStyle.DropDownList, BackColor=Theme.Input, ForeColor=Theme.Text };
            heap.Items.AddRange(new object[]{"1024 MiB","2048 MiB"}); heap.SelectedIndex=0;
            var driver=Input("Use Read driver setting to inspect the NVIDIA profile.",true); driver.ReadOnly=true; driver.MinimumSize=new Size(0,72);
            Row(t,"NVIDIA shader heap",heap,Action("Apply driver profile",()=>Apply(()=>NvidiaSetup("ApplyNvidia",heap.SelectedIndex==0?1024:2048))));
            Row(t,"Driver status",driver,Action("Read driver setting",async ()=>{
                try { string result=await Task.Run(()=>RunRuntime("nv-profile")); if(!driver.IsDisposed) driver.Text=result; }
                catch(Exception error) { if(!driver.IsDisposed) driver.Text=error.GetBaseException().Message; }
            }));
            WideRow(t,"Driver tools",Label("Driver changes require administrator approval.",10,false,Theme.Muted),
                Action("Remove override",()=>Apply(()=>NvidiaSetup("RemoveNvidia",1024))));
            var shortcutState=Label(ShortcutState(),10,false,Theme.Muted);
            WideRow(t,"Desktop shortcut",shortcutState,Action("Create shortcut",()=>Apply(()=>{
                CreateDesktopShortcut();
                shortcutState.Text=ShortcutState();
                message.Text="Liveleek shortcut added to your desktop.";
            })));
            return Scrolling(t);
        }
    }
}
