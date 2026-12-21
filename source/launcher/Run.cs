using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Windows.Forms;

namespace Liveleek {
    internal sealed partial class Launcher {
        void Launch() {
            Apply(()=>{
                if(Running) return;
                foreach(string name in Install.RuntimeProcesses)
                foreach(Process existing in Process.GetProcessesByName(name)) {
                    using(existing) {
                        if(!existing.HasExited) throw new InvalidOperationException("Close the current LARP session before launching another.");
                    }
                }
                install.PlaceCompatRuntime();
                PrepareMods();
                var start=install.StartInfo(profile);
                targetScreen=profile.Monitor; targetBorderless=profile.Display=="borderless"; positioned=false;
                string path=Path.Combine(install.Logs(profile),"liveleek-"+DateTime.Now.ToString("yyyyMMdd-HHmmss-fff")+".log");
                var writer=new StreamWriter(new FileStream(path,FileMode.CreateNew,FileAccess.Write,FileShare.ReadWrite),
                    new System.Text.UTF8Encoding(false),32*1024);
                var process=new Process { StartInfo=start };
                var gate=new object();
                long characters=0;
                bool capped=false, logDirty=false, logClosed=false;
                // The pipe readers share a lock. Buffer bursts so neither
                // reader flushes the file on every line it drains.
                var flushTimer=new System.Threading.Timer(_=>{
                    lock(gate) {
                        if(logClosed || !logDirty) return;
                        try { writer.Flush(); }
                        catch(IOException) { capped=true; }
                        logDirty=false;
                    }
                },null,System.Threading.Timeout.Infinite,System.Threading.Timeout.Infinite);
                Action closeLog=()=>{
                    flushTimer.Dispose();
                    lock(gate) {
                        logClosed=true;
                        try { writer.Dispose(); }
                        catch(IOException) { }
                    }
                };
                DataReceivedEventHandler receive=(s,e)=>{
                    if(e.Data==null) return;
                    lock(gate) {
                        if(capped || logClosed) return;
                        try {
                            writer.WriteLine(e.Data);
                            logDirty=true;
                            characters+=e.Data.Length+2;
                            if(characters>=32L*1024*1024) {
                                writer.WriteLine("Liveleek capture reached its 32-million-character limit.");
                                capped=true;
                            }
                        } catch(IOException) { capped=true; }
                    }
                };
                process.OutputDataReceived+=receive;
                process.ErrorDataReceived+=receive;
                try {
                    writer.WriteLine("Liveleek "+BuildIdentity.Version+" · "+ConsoleName(profile.Console)+" · RT "+(profile.RayTracing?"on":"off")+
                        " · "+install.Output(profile)+" · "+profile.Refresh+" Hz");
                    writer.Flush();
                    if(!process.Start()) throw new InvalidOperationException("Windows could not start LARP.");
                    process.BeginOutputReadLine(); process.BeginErrorReadLine();
                    flushTimer.Change(1000,1000);
                } catch {
                    closeLog(); process.Dispose(); throw;
                }
                child=process;
                logFile=path;
                System.Threading.Tasks.Task.Run(()=>{
                    process.WaitForExit();
                    closeLog();
                    if(!IsDisposed && IsHandleCreated)
                        BeginInvoke(new Action(()=>{
                            activityText="LARP exited with code "+process.ExitCode+".";
                            if(child==process) child=null;
                            process.Dispose(); message.Text=activityText; UpdateStatus(); RefreshLog();
                        }));
                    else process.Dispose();
                });
                if(webBackend) webMinimizeRequested=true; else WindowState=FormWindowState.Minimized;
            });
        }
        void Tick(object sender,EventArgs args) {
            if(Running && !positioned) {
                child.Refresh();
                IntPtr window=child.MainWindowHandle;
                if(window!=IntPtr.Zero) {
                    Screen screen=Screen.AllScreens.FirstOrDefault(s=>s.DeviceName==targetScreen) ?? Screen.PrimaryScreen;
                    Rectangle display=targetBorderless ? screen.Bounds : screen.WorkingArea;
                    NativeRect rect;
                    if(targetBorderless) positioned=SetWindowPos(window,IntPtr.Zero,display.X,display.Y,display.Width,display.Height,0x14);
                    else if(GetWindowRect(window,out rect)) {
                        int x=display.X+Math.Max(0,(display.Width-(rect.Right-rect.Left))/2);
                        int y=display.Y+Math.Max(0,(display.Height-(rect.Bottom-rect.Top))/2);
                        positioned=SetWindowPos(window,IntPtr.Zero,x,y,0,0,0x15);
                    }
                }
            }
        }
        internal void Preview(string path,string tab) {
            CreateControl();
            Location=new Point(-20000,-20000);
            Show();
            ShowPage(tab);
            Application.DoEvents();
            using(var image=new Bitmap(ClientSize.Width,ClientSize.Height)) {
                DrawToBitmap(image,new Rectangle(Point.Empty,ClientSize));
                image.Save(path,System.Drawing.Imaging.ImageFormat.Png);
            }
            Close();
        }
    }
    internal static class Program {
        [STAThread]
        static int Main(string[] args) {
            try {
                if((args.Length==5 || (args.Length==6 && args[5]=="--reopen")) && args[0]=="--apply-liveleek-update")
                    return UpdateWindow.ApplyAndWait(args[1],args[2],args[3],Int32.Parse(args[4]),args.Length==6);
                if(args.Length==2 && args[0]=="--wordmark") {
                    using(var image=new Bitmap(1160,238))
                    using(var graphics=Graphics.FromImage(image)) {
                        graphics.Clear(Theme.Base);
                        Theme.Logo(graphics,new Rectangle(34,29,1092,180));
                        image.Save(args[1],System.Drawing.Imaging.ImageFormat.Png);
                    }
                    return 0;
                }
                var install=new Install(Install.Discover(AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\','/')));
                // The runtime also answers the wizard and the setup page before a game start; a copy
                // that fails here is tried again, and said, at the start of the game.
                try { install.PlaceCompatRuntime(); } catch(IOException) { } catch(UnauthorizedAccessException) { }
                if(args.Length==2 && args[0]=="--self-test") { Test(install,args[1]); return 0; }
                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                if(args.Length==2 && args[0]=="--web-self-test") { WebBridgeTests.Run(args[1]); return 0; }
                Profile p;
                string notice=null;
                try { p=install.Read(); }
                catch(Exception error) {
                    p=new Profile(); notice="Could not load the saved profile. "+error.Message;
                    if(install.HasBackup) {
                        try { p=install.ReadBackup(); notice="Loaded the previous profile because the saved profile is damaged."; }
                        catch(IOException) { }
                        catch(ArgumentException) { }
                        catch(InvalidOperationException) { }
                        catch(System.Text.Json.JsonException) { }
                    }
                }
                // A newer public release is offered before the window opens (AutoUpdate).
                if(args.Length==0 && AutoUpdate.AtStart(install,p)) return 0;
                if(!args.Contains("--legacy-ui") && !(args.Length>=2 && args[0]=="--preview")) {
                    if(WebView2Installed()) return WebHost.Run(install,p,notice);
                    AskForWebView2();
                }
                using(var launcher=new Launcher(install,p,notice)) {
                    if(args.Length>=2 && args[0]=="--preview") {
                        if(args.Length>=4 && args[3]=="compact") launcher.Size=launcher.MinimumSize;
                        launcher.Preview(args[1],args.Length>=3?args[2]:"Play");
                    }
                    else Application.Run(launcher);
                }
                return 0;
            } catch(Exception error) {
                if(args.Length>=2 && args[0].StartsWith("--"))
                    File.WriteAllText(args[1]+".error.txt",error.ToString());
                else MessageBox.Show(error.Message,"Liveleek",MessageBoxButtons.OK,MessageBoxIcon.Error);
                return 1;
            }
        }
        // The launcher's window is Microsoft Edge WebView2 (Photino); .NET is bundled and the
        // runtime's VC++ DLLs ship in bin/, so WebView2 is the one thing a PC may lack (the
        // installer offers it). Its Evergreen runtime registers its version under EdgeUpdate's
        // client key (machine-wide, or per user); missing, the launcher says where to get it and
        // opens its classic window.
        const string WebView2Client=@"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
        const string WebView2Download="https://developer.microsoft.com/en-us/microsoft-edge/webview2/";
        internal static bool WebView2Installed() {
            foreach(var key in new[] {
                @"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\"+WebView2Client,
                @"HKEY_LOCAL_MACHINE\SOFTWARE\"+WebView2Client,
                @"HKEY_CURRENT_USER\Software\"+WebView2Client }) {
                try {
                    if(WebView2Version(Microsoft.Win32.Registry.GetValue(key,"pv",null) as string)) return true;
                } catch(System.Security.SecurityException) { } catch(IOException) { }
            }
            return false;
        }
        internal static bool WebView2Version(string pv) {
            return !String.IsNullOrWhiteSpace(pv) && pv.Trim()!="0.0.0.0";
        }
        static void AskForWebView2() {
            const string ask="Liveleek's launcher needs the Microsoft Edge WebView2 Runtime (Evergreen, x64), "+
                "which this PC does not have.\n\nOpen Microsoft's download page now? Install the Evergreen "+
                "Bootstrapper or Standalone x64 installer (or run Install Liveleek.exe again), then start Liveleek again.\n\n"+
                "Until then the launcher opens in its classic window.";
            if(MessageBox.Show(ask,"Liveleek needs WebView2",MessageBoxButtons.YesNo,MessageBoxIcon.Warning)!=DialogResult.Yes) return;
            try { Process.Start(new ProcessStartInfo(WebView2Download) { UseShellExecute=true })?.Dispose(); }
            catch(System.ComponentModel.Win32Exception) { }
        }
        static void TestAutoUpdate() {
            Action<bool,string> check=(ok,what)=>{ if(!ok) throw new InvalidOperationException("Auto-update check: "+what); };
            check(AutoUpdate.Newer("1.3.15.kangaroo","1.3.14.kangaroo"),"newer patch");
            check(AutoUpdate.Newer("1.4.0.wombat","1.3.14.kangaroo"),"newer minor");
            check(AutoUpdate.Newer("1.3.19.wallaby","1.3.18.kangaroo"),"newer patch, new suffix");
            check(!AutoUpdate.Newer("1.3.18.kangaroo","1.3.19.wallaby"),"older patch, old suffix");
            check(AutoUpdate.Newer("v1.3.14.1","1.3.14.kangaroo"),"longer version");
            check(!AutoUpdate.Newer("1.3.14.kangaroo","1.3.14.kangaroo"),"same version");
            check(!AutoUpdate.Newer("1.3.12.kangaroo","1.3.14.kangaroo"),"older version");
            check(!AutoUpdate.Newer("release","1.3.14.kangaroo"),"unnumbered tag");
            string hash=new string('a',64);
            string sample="{\"tag_name\":\"1.3.15.kangaroo\",\"draft\":false,\"html_url\":\"https://github.com/"+AutoUpdate.Repository+"/releases/tag/1.3.15.kangaroo\",\"body\":\"notes\",\"assets\":["+
                "{\"name\":\"Liveleek-Windows-x64-1.3.15.kangaroo-FULL.zip\",\"size\":9,\"digest\":\"sha256:"+new string('b',64)+"\",\"browser_download_url\":\"https://github.com/"+AutoUpdate.Repository+"/releases/download/1.3.15.kangaroo/Liveleek-Windows-x64-1.3.15.kangaroo-FULL.zip\"},"+
                "{\"name\":\"Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip\",\"size\":52428800,\"digest\":\"sha256:"+hash+"\",\"browser_download_url\":\"https://github.com/"+AutoUpdate.Repository+"/releases/download/1.3.15.kangaroo/Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip\"},"+
                "{\"name\":\"Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip.sha256\",\"size\":100,\"digest\":null,\"browser_download_url\":\"https://github.com/"+AutoUpdate.Repository+"/releases/download/1.3.15.kangaroo/Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip.sha256\"}]}";
            var release=AutoUpdate.Parse(sample);
            check(release!=null && release.Version=="1.3.15.kangaroo" && release.Digest==hash && release.Size==52428800 &&
                release.ZipName.EndsWith("-UPDATE.zip") && release.ShaUrl.EndsWith(".sha256"),"release parse");
            check(AutoUpdate.Parse(sample.Replace("https://github.com/"+AutoUpdate.Repository+"/releases/download/1.3.15.kangaroo/Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip\"","https://example.com/x.zip\""))==null,"foreign download host refused");
            check(AutoUpdate.Parse(sample.Replace("sha256:"+hash,"md5:00"))==null,"missing digest refused");
            check(AutoUpdate.ShaFile(hash.ToUpperInvariant()+"  Liveleek-UPDATE.zip\r\n")==hash,"sha256 file");
            check(AutoUpdate.ShaFile("nothing here")==null,"sha256 file without a hash");
            check(new Profile().CheckUpdates,"updates checked by default");
        }
        static void Test(Install packaged,string report) {
            Launcher.TestControllerNavigation();
            if(!WebView2Version("131.0.2903.70") || WebView2Version("0.0.0.0") || WebView2Version(" ") || WebView2Version(null))
                throw new InvalidOperationException("WebView2 runtime version check");
            TestAutoUpdate();
            string root=Path.Combine(Path.GetDirectoryName(Path.GetFullPath(report)),"smoke-"+Guid.NewGuid().ToString("N"));
            var install=new Install(root);
            Directory.CreateDirectory(install.Shaders);
            File.WriteAllText(install.Runtime,"inert test file");
            File.WriteAllText(Path.Combine(install.Shaders,"test.dxil"),"inert test shader");
            var defaults = new Profile();
            if(defaults.Upscaler!="off" || defaults.FrameGen!="off" || defaults.RayReconstruction ||
                defaults.Advanced.ContainsKey("LARP_TEX_COMPACT") || defaults.Advanced.ContainsKey("LARP_FG_BACKEND"))
                throw new Exception("The fresh profile enables optional GPU features.");
            // 1.3.44: lowering texture detail when VRAM is full is on for a fresh profile.
            if(!defaults.TexturePressure) throw new Exception("Texture pressure is not on by default.");
            // 1.3.45: Diagnostic mode (DRED and the hitch log) is off for a fresh profile.
            if(defaults.DiagnosticMode) throw new Exception("Diagnostic mode is on by default.");
            // 1.3.51: the small VRAM margin is off for a fresh profile.
            if(defaults.SmallVramMargin) throw new Exception("The small VRAM margin is on by default.");
            // The runtime build for this CPU: bin/larp.exe unless the CPU lacks its instructions
            // and bin/larp-compat.exe is there.
            if(!String.Equals(Install.RuntimeFor(install.Bin,false),Path.Combine(install.Bin,"larp.exe"),StringComparison.OrdinalIgnoreCase))
                throw new Exception("Without larp-compat.exe the runtime is not bin/larp.exe.");
            File.WriteAllText(Path.Combine(install.Bin,Install.CompatRuntimeName),"inert test file");
            if(!String.Equals(Install.RuntimeFor(install.Bin,false),Path.Combine(install.Bin,Install.CompatRuntimeName),StringComparison.OrdinalIgnoreCase) ||
                !String.Equals(Install.RuntimeFor(install.Bin,true),Path.Combine(install.Bin,"larp.exe"),StringComparison.OrdinalIgnoreCase))
                throw new Exception("The runtime build is not chosen by the CPU.");
            // 1.3.54.1: it ships in assets/runtime/, which every older updater takes, and goes to bin/
            // only on such a CPU, over another version's.
            string shipped=Path.Combine(root,Install.CompatPayload.Replace('/',Path.DirectorySeparatorChar)), placed=Path.Combine(install.Bin,Install.CompatRuntimeName);
            Directory.CreateDirectory(Path.GetDirectoryName(shipped)); File.WriteAllText(shipped,"inert new version");
            if(Install.PlaceCompatRuntime(root,true) || File.ReadAllText(placed)!="inert test file") throw new Exception("The compat runtime is replaced on a CPU that does not run it.");
            if(!Install.PlaceCompatRuntime(root,false) || File.ReadAllText(placed)!="inert new version") throw new Exception("The shipped compat runtime is not put in bin/.");
            if(Install.PlaceCompatRuntime(root,false)) throw new Exception("The compat runtime is copied again when it is the same.");
            File.Delete(placed);
            if(!Install.CpuRunsOptimized()) throw new Exception("This PC's CPU is not counted as x86-64-v3 (the build PC has one).");
            var p=new Profile { Game="Game Folder", Upscaler="off", FrameGen="off", Console="series-s", RayTracing=false, Refresh="180" };
            string exe=install.GameExe(p);
            Directory.CreateDirectory(Path.GetDirectoryName(exe));
            File.WriteAllText(exe,"inert test title");
            if(install.Check(p)!=null) throw new Exception(install.Check(p));
            var start=install.StartInfo(p);
            if(!start.Arguments.Contains("--console series-s") || !start.Arguments.Contains("\""+exe+"\"") ||
                start.EnvironmentVariables["LARP_NO_RT"]!="1" || start.EnvironmentVariables["LARP_UPSCALER_SCALE"]!="0.5" || start.EnvironmentVariables["LARP_HOST_FRAME_RATE"]!="180" ||
                start.EnvironmentVariables["LARP_PIPELINE_CACHE_DIR"]!=Path.Combine(root,"cache","pipelines") ||
                start.EnvironmentVariables["TEMP"]!=Path.Combine(root,"temp") ||
                start.EnvironmentVariables["LARP_WARM"]!="used" || start.EnvironmentVariables["LARP_KEPT_ORDER"]!="0" ||
                start.EnvironmentVariables["LARP_TEXTURE_PRESSURE"]!="on" || start.EnvironmentVariables["LARP_DLSS_PRESET"]!="M") throw new Exception("Launch arguments or child environment do not match the profile.");
            if(start.EnvironmentVariables["LARP_RAY_RECONSTRUCTION"]!="0") throw new Exception("Ray Reconstruction is not off by default.");
            if(start.EnvironmentVariables.ContainsKey("LARP_D3D12_DRED") || start.EnvironmentVariables.ContainsKey("LARP_HITCH_LOG"))
                throw new Exception("Diagnostic switches reach the runtime with Diagnostic mode off.");
            if(start.EnvironmentVariables.ContainsKey("LARP_VRAM_MARGIN_MB")) throw new Exception("A VRAM margin reaches the runtime with the switch off.");
            p.SmallVramMargin=true; p.Advanced["LARP_VRAM_MARGIN_MB"]="2048";
            if(install.StartInfo(p).EnvironmentVariables["LARP_VRAM_MARGIN_MB"]!="small") throw new Exception("The small VRAM margin did not reach the runtime.");
            p.SmallVramMargin=false;
            if(install.StartInfo(p).EnvironmentVariables["LARP_VRAM_MARGIN_MB"]!="2048") throw new Exception("The Advanced VRAM margin did not reach the runtime.");
            p.Advanced.Remove("LARP_VRAM_MARGIN_MB");
            p.DiagnosticMode=true;
            start=install.StartInfo(p);
            if(start.EnvironmentVariables["LARP_D3D12_DRED"]!="1" || start.EnvironmentVariables["LARP_HITCH_LOG"]!="1")
                throw new Exception("Diagnostic mode did not reach the runtime.");
            p.DiagnosticMode=false;
            p.TexturePressure=false; p.DlssPreset="K"; p.RayReconstruction=true;
            start=install.StartInfo(p);
            if(start.EnvironmentVariables["LARP_TEXTURE_PRESSURE"]!="off" || start.EnvironmentVariables["LARP_DLSS_PRESET"]!="K" || start.EnvironmentVariables["LARP_RAY_RECONSTRUCTION"]!="1")
                throw new Exception("Texture pressure, DLSS preset or Ray Reconstruction did not reach the runtime.");
            p.RayTracing=true; p.Console="series-x"; p.CardBudget="10640";
            p.Warmup="Full warmup"; p.MipEviction="Title-guided";
            start=install.StartInfo(p);
            if(start.EnvironmentVariables["LARP_WARM"]!="0" || start.EnvironmentVariables["LARP_KEPT_ORDER"]!="1")
                throw new Exception("Performance controls did not reach the runtime.");
            if(start.EnvironmentVariables["LARP_NO_RT"]!="0" || !start.Arguments.Contains("--card-budget 10640"))
                throw new Exception("RT on or manual card budget did not reach the runtime command.");
            p.MipEviction="Title-guided + report";
            if(install.StartInfo(p).EnvironmentVariables["LARP_KEPT_ORDER"]!="1+report")
                throw new Exception("Combined title-guided eviction and reporting did not reach the runtime.");
            p.MipEviction="Least recently used";
            if(install.StartInfo(p).EnvironmentVariables["LARP_KEPT_ORDER"]!="0")
                throw new Exception("Least-recently-kept eviction did not reach the runtime.");
            p.MipEviction="Report only";
            if(install.StartInfo(p).EnvironmentVariables["LARP_KEPT_ORDER"]!="report")
                throw new Exception("Least-recently-kept eviction plus reporting did not reach the runtime.");
            install.Save(p);
            if(!install.Read().RayTracing || install.Read().Refresh!="180") throw new Exception("Profile did not round-trip.");
            p.Refresh="240"; install.Save(p);
            if(!install.HasBackup || install.ReadBackup().Refresh!="180" || install.Read().Refresh!="240")
                throw new Exception("Previous profile was not kept during save.");
            Field setting=install.GameFields.First();
            string ini=install.SettingsFile(p);
            Install.Write(ini,"[unrelated]\nkeep=this\n");
            Install.UpdateIni(ini,new Dictionary<Field,string>{{setting,setting.Choices.First()}});
            if(Install.ReadIni(ini)["keep"]!="this" || Install.ReadIni(ini)[setting.Key]!=setting.Choices.First())
                throw new Exception("INI update lost an existing setting.");
            if(packaged.EnvFields.Count<30 || packaged.GameFields.Count<15) throw new Exception("Incomplete settings catalog.");
            // Frame-rate limit: the title paced at the limit over frame generation's multiplier.
            Func<string,string,string,string,string,string> rate=(up,fg,gen,refresh,max)=>
                Install.HostRate(new Profile { Upscaler=up, FrameGen=fg, Generator=gen, Refresh=refresh, MaxFps=max });
            if(rate("off","off","dlss","180","180")!="180" || rate("dlss","2x","dlss","180","180")!="90" ||
                rate("dlss","4x","dlss","165","165")!="41" || rate("dlss","4x","dlss","165","Off")!="165" ||
                rate("dlss","4x","fsr","180","180")!="90" || rate("dlss","2x","dlss","60","180")!="60" ||
                rate("dlss","2x","dlss","Automatic","Off")!="")
                throw new Exception("Frame-rate limit does not pace the title at the limit over the frame-generation multiplier.");
            Directory.Delete(root,true);
            File.WriteAllText(report,"PASS: controller stick mapping, profile round-trip, Series X/S, RT, frame pacing, budgets, warmup, mip eviction, portable paths and INI preservation."+Environment.NewLine+
                packaged.GameFields.Count+" game settings. "+packaged.EnvFields.Count+" runtime environment keys.");
        }
    }
}
