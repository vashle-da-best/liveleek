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
                foreach(Process existing in Process.GetProcessesByName("larp")) {
                    using(existing) {
                        if(!existing.HasExited) throw new InvalidOperationException("Close the current LARP session before launching another.");
                    }
                }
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
                if(args.Length==5 && args[0]=="--apply-liveleek-update")
                    return UpdateWindow.ApplyAndWait(args[1],args[2],args[3],Int32.Parse(args[4]));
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
                if(!args.Contains("--legacy-ui") && !(args.Length>=2 && args[0]=="--preview")) return WebHost.Run(install,p,notice);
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
        static void Test(Install packaged,string report) {
            Launcher.TestControllerNavigation();
            string root=Path.Combine(Path.GetDirectoryName(Path.GetFullPath(report)),"smoke-"+Guid.NewGuid().ToString("N"));
            var install=new Install(root);
            Directory.CreateDirectory(install.Shaders);
            File.WriteAllText(install.Runtime,"inert test file");
            File.WriteAllText(Path.Combine(install.Shaders,"test.dxil"),"inert test shader");
            var defaults = new Profile();
            if(defaults.Upscaler!="off" || defaults.FrameGen!="off" || defaults.TexturePressure || defaults.RayReconstruction ||
                defaults.Advanced.ContainsKey("LARP_TEX_COMPACT") || defaults.Advanced.ContainsKey("LARP_FG_BACKEND"))
                throw new Exception("The fresh profile enables optional GPU features.");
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
                start.EnvironmentVariables["LARP_WARM"]!="used" || start.EnvironmentVariables["LARP_KEPT_ORDER"]!="report" ||
                start.EnvironmentVariables["LARP_TEXTURE_PRESSURE"]!="off" || start.EnvironmentVariables["LARP_DLSS_PRESET"]!="M") throw new Exception("Launch arguments or child environment do not match the profile.");
            if(start.EnvironmentVariables["LARP_RAY_RECONSTRUCTION"]!="0") throw new Exception("Ray Reconstruction is not off by default.");
            p.TexturePressure=true; p.DlssPreset="K"; p.RayReconstruction=true;
            start=install.StartInfo(p);
            if(start.EnvironmentVariables["LARP_TEXTURE_PRESSURE"]!="on" || start.EnvironmentVariables["LARP_DLSS_PRESET"]!="K" || start.EnvironmentVariables["LARP_RAY_RECONSTRUCTION"]!="1")
                throw new Exception("Texture pressure, DLSS preset or Ray Reconstruction did not reach the runtime.");
            p.RayTracing=true; p.Console="series-x"; p.CardBudget="10640";
            p.Warmup="Full warmup"; p.MipEviction="Title-guided";
            start=install.StartInfo(p);
            if(start.EnvironmentVariables["LARP_WARM"]!="0" || start.EnvironmentVariables["LARP_KEPT_ORDER"]!="1")
                throw new Exception("Performance controls did not reach the runtime.");
            if(start.EnvironmentVariables["LARP_NO_RT"]!="0" || !start.Arguments.Contains("--card-budget 10640"))
                throw new Exception("RT on or manual card budget did not reach the runtime command.");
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
