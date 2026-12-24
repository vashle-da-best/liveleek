using System;
using System.Drawing;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Windows.Forms;
using Photino.NET;

namespace Liveleek {
    internal static class WebHost {
        const string Title="Liveleek — XII";
        [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr hwnd,int command);
        [DllImport("user32.dll")] static extern bool PostMessage(IntPtr hwnd,uint message,IntPtr wparam,IntPtr lparam);
        [DllImport("user32.dll")] static extern bool IsZoomed(IntPtr hwnd);
        [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
        [DllImport("user32.dll")] static extern bool GetCursorPos(out Point point);
        [DllImport("user32.dll")] static extern bool ReleaseCapture();
        [DllImport("user32.dll")] static extern short GetAsyncKeyState(int key);
        [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
        [DllImport("user32.dll")] static extern bool IsIconic(IntPtr hwnd);
        [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr hwnd,IntPtr after,int x,int y,int width,int height,uint flags);
        [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd,out WindowRect rect);
        [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr hwnd);
        [DllImport("user32.dll")] static extern int SetWindowRgn(IntPtr hwnd,IntPtr region,bool redraw);
        [DllImport("gdi32.dll")] static extern IntPtr CreateRoundRectRgn(int left,int top,int right,int bottom,int width,int height);
        [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr region);
        [StructLayout(LayoutKind.Sequential)]
        struct WindowRect { public int Left,Top,Right,Bottom; }
        const uint SystemCommand=0x0112, CloseMessage=0x0010, NonClientButtonDown=0x00A1;
        const int Minimize=0xF020, Maximize=0xF030, Restore=0xF120;

        /// The classic window only (liveleek-ui.json "classicWindow"): a round region, no frame.
        static void ShapeWindow(IntPtr handle) {
            if(handle==IntPtr.Zero || !GetWindowRect(handle,out var rect)) return;
            if(IsZoomed(handle)) { SetWindowRgn(handle,IntPtr.Zero,true); return; }
            int diameter=(int)Math.Round(24*GetDpiForWindow(handle)/96.0);
            IntPtr region=CreateRoundRectRgn(0,0,rect.Right-rect.Left+1,rect.Bottom-rect.Top+1,diameter,diameter);
            if(region!=IntPtr.Zero && SetWindowRgn(handle,region,true)==0) DeleteObject(region);
        }

        static void WindowCommand(IntPtr handle,string action,JsonElement command,bool native) {
            if(handle==IntPtr.Zero) return;
            switch(action) {
                // The framed window: Windows moves and sizes it itself, as if its own title bar or
                // top border had been pressed (so snapping and the drag out of a maximised window
                // work). The button is down in the WebView, which holds the mouse: let go first.
                case "drag": case "resize": {
                    if(!native || !GetCursorPos(out var at)) break;
                    int code=2; // HTCAPTION
                    if(action=="resize") {
                        if(IsZoomed(handle)) break;
                        string edge=command.TryGetProperty("edge",out var e) ? e.GetString() : null;
                        code=edge=="top"?12:edge=="top-left"?13:edge=="top-right"?14:0;
                        if(code==0) break;
                        // Let go already (the launcher was busy): Windows' sizing would start all
                        // the same and hold on to the mouse until the next click. 23: buttons swapped.
                        if(GetAsyncKeyState(GetSystemMetrics(23)!=0 ? 2 : 1)>=0) break;
                    }
                    ReleaseCapture();
                    PostMessage(handle,NonClientButtonDown,(IntPtr)code,(IntPtr)(((at.Y & 0xFFFF)<<16) | (at.X & 0xFFFF)));
                    break;
                }
                // The classic window: the page reports where the title bar is held.
                case "move":
                    if(native || IsZoomed(handle) || !GetCursorPos(out var cursor)) break;
                    double x=command.GetProperty("x").GetDouble(), y=command.GetProperty("y").GetDouble();
                    if(!(x>=0 && x<=16384 && y>=0 && y<=43)) break;
                    double scale=GetDpiForWindow(handle)/96.0;
                    const uint NoSizeNoZOrderNoActivate=0x15;
                    SetWindowPos(handle,IntPtr.Zero,cursor.X-(int)Math.Round(x*scale),
                        cursor.Y-(int)Math.Round(y*scale),0,0,NoSizeNoZOrderNoActivate);
                    break;
                case "minimize":
                    PostMessage(handle,SystemCommand,(IntPtr)Minimize,IntPtr.Zero);
                    break;
                case "maximize":
                    PostMessage(handle,SystemCommand,(IntPtr)(IsZoomed(handle)?Restore:Maximize),IntPtr.Zero);
                    break;
                case "close":
                    PostMessage(handle,CloseMessage,IntPtr.Zero,IntPtr.Zero);
                    break;
            }
        }
        internal static byte[] Bytes(string resource) {
            using var input=Assembly.GetExecutingAssembly().GetManifestResourceStream(resource) ?? throw new InvalidOperationException("Missing resource: "+resource);
            using var bytes=new MemoryStream();
            input.CopyTo(bytes);
            return bytes.ToArray();
        }
        /// The page as the window loads it. Its three pictures are named once, as CSS variables
        /// (1.3.57 carried the logo three times and put the wordmark into every Play redraw).
        internal static string Markup(string script=null) {
            Func<string,string,string> picture=(resource,kind)=>"url('data:image/"+kind+";base64,"+Convert.ToBase64String(Bytes(resource))+"')";
            string assets=":root{--logo:"+picture("Liveleek.WebLogo","png")+";--wordmark:"+picture("Liveleek.WebWordmark","png")
                +";--skyline:"+picture("Liveleek.Skyline","webp")+"}";
            string markup=Encoding.UTF8.GetString(Bytes("Liveleek.Web"));
            if(markup.Length>0 && markup[0]=='\uFEFF') markup=markup.Substring(1);
            if(!markup.Contains("/*ASSETS*/")) throw new InvalidOperationException("The launcher page has no place for its pictures.");
            if(!markup.Contains("/*VERSIONS*/[]")) throw new InvalidOperationException("The launcher page has no place for its versions.");
            // The serializer writes < and > as escapes: no text in it can end the script.
            markup=markup.Replace("/*ASSETS*/",assets).Replace("/*VERSIONS*/[]",JsonSerializer.Serialize(News.All,new JsonSerializerOptions { IncludeFields=true }));
            return script==null ? markup : markup.Replace("</body>","<script>"+script+"</script></body>");
        }
        /// How long the page may take to say its first word. Counted in the window's own ticks, so
        /// that a PC that slept meanwhile does not use it up. Long, for a cold start from a slow disk: who does
        /// not want to wait closes the empty window (EmptyFor).
        internal static TimeSpan Patience=TimeSpan.FromSeconds(40);
        /// A window closed before that by the player, who saw it empty for this long, counts as well.
        internal static TimeSpan EmptyFor=TimeSpan.FromSeconds(8);
        /// And how long WebView2 may go without any browser process: it starts one first of all, so
        /// without one there is nothing to wait for.
        internal static TimeSpan WithoutBrowser=TimeSpan.FromSeconds(12);
        /// Tests only: the window stands outside every screen, and what happens at the page's first word.
        internal static Action<IntPtr> TestOpened; internal static bool TestAside;
        [DllImport("user32.dll")] static extern bool PeekMessage(out Message message,IntPtr hwnd,uint first,uint last,uint remove);

        [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)]
        struct Listed { public uint Size, Usage, Id; public IntPtr Heap; public uint Module, Threads, Parent; public int Priority; public uint Flags; [MarshalAs(UnmanagedType.ByValTStr,SizeConst=260)] public string Name; }
        [DllImport("kernel32.dll",SetLastError=true)] static extern IntPtr CreateToolhelp32Snapshot(uint what,uint process);
        [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] static extern bool Process32FirstW(IntPtr list,ref Listed entry);
        [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] static extern bool Process32NextW(IntPtr list,ref Listed entry);
        [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
        /// Ends the WebView2 browser this process started for a window that never came up. Left alone it
        /// can stay for good, with an error box of its own, and hold the window's data folder.
        internal static int EndBrowser() { using(var me=System.Diagnostics.Process.GetCurrentProcess()) return EndBrowser(me.Id,me.StartTime.ToUniversalTime().Ticks); }
        /// The same for a launcher that has ended (`owner`, started at `since`).
        internal static int EndBrowser(int owner,long since) {
            int ended=0;
            foreach(int id in Browsers(owner))
                try {
                    using(var browser=System.Diagnostics.Process.GetProcessById(id))
                        // Numbers are used again: one older than this process is not its child.
                        if(browser.StartTime.ToUniversalTime().Ticks>=since) { browser.Kill(true); browser.WaitForExit(3000); ended++; }
                } catch(ArgumentException) { } catch(InvalidOperationException) { } catch(System.ComponentModel.Win32Exception) { }
            return ended;
        }
        /// Whether a browser works for this window: its own, or, where another program uses the same data
        /// folder (a second Liveleek), that one's, which holds this file open and takes it along when it ends.
        internal static bool HasBrowser(string folder) {
            string set=Environment.GetEnvironmentVariable("WEBVIEW2_USER_DATA_FOLDER");
            return Browsers(Environment.ProcessId).Count>0 || File.Exists(Path.Combine(String.IsNullOrEmpty(set) ? folder ?? FullSetup.SharedFolder : set,"EBWebView","lockfile"));
        }
        static System.Collections.Generic.List<int> Browsers(int owner) {
            var found=new System.Collections.Generic.List<int>(); IntPtr list=CreateToolhelp32Snapshot(2,0);
            if(list==(IntPtr)(-1)) return found;
            try {
                var entry=new Listed { Size=(uint)Marshal.SizeOf<Listed>() };
                for(bool more=Process32FirstW(list,ref entry);more;more=Process32NextW(list,ref entry))
                    if(entry.Parent==(uint)owner && String.Equals(entry.Name,"msedgewebview2.exe",StringComparison.OrdinalIgnoreCase)) found.Add((int)entry.Id);
            } finally { CloseHandle(list); }
            return found;
        }

        /// Until the page has spoken, a failure is written into `full` (FullKind.Stopped) and everything
        /// that was begun is undone, so that the classic window can open (Run.cs starts it anew). After it, an
        /// error goes to the caller as it always did.
        internal static int Run(Install install,Profile profile,string notice,bool firstRun,FullState full) {
            Bench.Mark("run");
            var ui=UiState.Load(install);
            // The WebView's own colour before the page has drawn: the page's background, not white.
            Environment.SetEnvironmentVariable("WEBVIEW2_DEFAULT_BACKGROUND_COLOR","FF100E1C");
            // Native dialogs, timers and the existing async setup handlers must stay on the
            // STA that owns the invisible logic host. Photino pumps Windows messages on it.
            SynchronizationContext.SetSynchronizationContext(new WindowsFormsSynchronizationContext());
            string session=Path.Combine(Path.GetTempPath(),"Liveleek-Web-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(session);
            Launcher backend=null;
            bool spoke=false, gaveUp=false, without=false, closed=false; int ticks=0, seen=0; Exception failed=null; string opening=null;
            const int Tick=250;
            var watch=new System.Windows.Forms.Timer { Interval=Tick };
            try {
                opening=FullSetup.Opening(install.Temp(profile));
                string html=Path.Combine(session,"index.html"), icon=Path.Combine(session,"Liveleek.ico");
                File.WriteAllBytes(icon,Bytes("Liveleek.Icon"));
                File.WriteAllText(html,Markup(Bench.On ? Bench.PageScript : null));
                Bench.Mark("html");
                bool handling=false, native=false, listening=false, maximized=false;
                // The page holds text that is not saved (a mod's settings file). It says so when
                // that changes, and answers "asked" when it has been told of a close.
                bool unsaved=false; long asked=0;
                Rectangle place;
                if(ui.ClassicWindow) {
                    Rectangle work=Screen.PrimaryScreen.WorkingArea;
                    var size=new Size(Math.Min(1200,work.Width),Math.Min(725,work.Height));
                    place=new Rectangle(new Point(work.Left+(work.Width-size.Width)/2,work.Top+(work.Height-size.Height)/2),size);
                } else place=WindowFrame.Placement(ui);
                // Photino otherwise writes every message, whole, to a console nobody reads.
                var window=new PhotinoWindow().SetLogVerbosity(0).SetTitle(Title).SetChromeless(true)
                    .SetUseOsDefaultLocation(false).SetUseOsDefaultSize(false)
                    .SetLocation(place.Location).SetSize(place.Size)
                    .SetIconFile(icon).SetResizable(true).SetContextMenuEnabled(false).SetDevToolsEnabled(false);
                if(full.Folder!=null) window.SetTemporaryFilesPath(full.Folder);
                if(TestAside) window.SetLocation(new Point(-20000,-20000));
                watch.Tick+=(s,e)=> {
                    if(spoke) return;
                    ticks++;
                    // Looked at once a second, and not in the first three, which an ordinary start needs.
                    if(ticks>=12 && ticks%4==0 && HasBrowser(full.Folder)) seen=ticks;
                    without=(ticks-seen)*Tick>=WithoutBrowser.TotalMilliseconds;
                    if(!without && ticks*Tick<Patience.TotalMilliseconds) return;
                    watch.Stop(); gaveUp=true;
                    // An error box Photino may have put up belongs to the window and goes with it.
                    PostMessage(window.WindowHandle,CloseMessage,IntPtr.Zero,IntPtr.Zero);
                };
                watch.Start();
                Action tellWindow=()=> {
                    if(!listening) return;
                    window.SendWebMessage(JsonSerializer.Serialize(new { kind="window", native, maximized=IsZoomed(window.WindowHandle) }));
                };
                window.RegisterWindowCreatedHandler((sender,args) => {
                    IntPtr handle=window.WindowHandle;
                    // An exception must not leave through Photino's native code: that ends the process.
                    try {
                    Bench.Mark("created");
                    native=!ui.ClassicWindow && WindowFrame.Attach(handle);
                    // A size event of the window's creation has come by before the frame was there and cut
                    // the old window's round region; with a region Windows draws the old grey border.
                    if(native) SetWindowRgn(handle,IntPtr.Zero,true); else ShapeWindow(handle);
                    // The logic host is built here and not before the window (as up to 1.3.57):
                    // WebView2 is starting its processes meanwhile, so the two no longer queue.
                    backend=new Launcher(install,profile,notice,true);
                    backend.WebWindowHandle=handle;
                    backend.StartWeb(ui,firstRun,json=>{ if(!listening) return; backend?.WebPushed(); window.SendWebMessage(json); },true);
                    Bench.Mark("backend");
                    // A window started hidden (a test) stays hidden.
                    if(native && ui.Maximized && IsWindowVisible(handle)) ShowWindow(handle,3);
                    } catch(Exception e) { failed=e; PostMessage(handle,CloseMessage,IntPtr.Zero,IntPtr.Zero); }
                });
                window.RegisterSizeChangedHandler((sender,sizeChanged) => {
                    IntPtr handle=window.WindowHandle;
                    if(!native) ShapeWindow(handle);
                    bool now=IsZoomed(handle);
                    if(now!=maximized) { maximized=now; tellWindow(); }
                });
                window.RegisterWebMessageReceivedHandler((sender,raw)=> {
                    // Queue after the native WebView callback returns, allowing native dialogs
                    // to pump messages without nesting the WebView callback.
                    if(raw==null || backend==null || failed!=null || gaveUp) return;
                    if(!spoke) { spoke=true; watch.Stop(); FullSetup.Opened(opening); backend.WebOpened(); TestOpened?.Invoke(window.WindowHandle); }
                    if(raw.Length>4_000_000) {
                        // Answered, or the page would wait for ever (it checks the length itself too).
                        backend.BeginInvoke(new Action(()=>window.SendWebMessage(JsonSerializer.Serialize(new { kind="error", message="That text is too long." }))));
                        return;
                    }
                    backend.BeginInvoke(new Action(()=> {
                        if(backend.IsDisposed) return;
                        bool ownsDispatch=false;
                        try {
                            using var doc=JsonDocument.Parse(raw);
                            Bench.Mark("firstMessage");
                            if(Bench.Handle(doc.RootElement,()=>WindowFrame.Facts(window.WindowHandle,Environment.GetEnvironmentVariable("LIVELEEK_BENCH_PLACE")),
                                ()=>PostMessage(window.WindowHandle,CloseMessage,IntPtr.Zero,IntPtr.Zero))) return;
                            backend.WebWindowHandle=window.WindowHandle;
                            listening=true;
                            if(doc.RootElement.TryGetProperty("kind",out var kind) && kind.GetString()=="window") {
                                string action=doc.RootElement.TryGetProperty("action",out var a) && a.ValueKind==JsonValueKind.String ? a.GetString() : null;
                                if(action=="state") { maximized=IsZoomed(window.WindowHandle); tellWindow(); }
                                else if(action=="shown") Bench.Mark("firstRender");
                                else if(action=="unsaved") { unsaved=doc.RootElement.TryGetProperty("value",out var u) && u.ValueKind==JsonValueKind.True; asked=0; }
                                else if(action=="asked") asked=0;
                                else if(action!=null) WindowCommand(backend.WebWindowHandle,action,doc.RootElement,native);
                                return;
                            }
                            if(handling) { window.SendWebMessage(JsonSerializer.Serialize(new { kind="busy" })); return; }
                            ownsDispatch=handling=true;
                            window.SendWebMessage(backend.WebAnswer(doc.RootElement));
                            Bench.Mark("firstState");
                            if(backend.TakeMinimizeRequest() && backend.WebWindowHandle!=IntPtr.Zero) ShowWindow(backend.WebWindowHandle,6);
                        } catch(Exception e) {
                            window.SendWebMessage(JsonSerializer.Serialize(new { kind="error", message=e.GetBaseException().Message }));
                        } finally {
                            if(ownsDispatch) {
                                handling=false;
                                if(backend.WebCloseRequested && backend.WebWindowHandle!=IntPtr.Zero)
                                    PostMessage(backend.WebWindowHandle,CloseMessage,IntPtr.Zero,IntPtr.Zero);
                            }
                        }
                    }));
                });
                window.RegisterWindowClosingHandler((sender,args)=> {
                    if(gaveUp || failed!=null) return false;
                    if(backend!=null && (backend.WebRunning || handling)) {
                        if(backend.WebWindowHandle!=IntPtr.Zero) ShowWindow(backend.WebWindowHandle,6);
                        return true;
                    }
                    // Alt+F4 and the taskbar do not pass through the page, which asks before typed text
                    // is thrown away. If it did not answer the last time, the window closes.
                    if(unsaved && listening && !(backend!=null && backend.WebCloseRequested) && (asked==0 || Environment.TickCount64-asked<2000)) {
                        if(asked==0) {
                            asked=Environment.TickCount64;
                            if(IsIconic(window.WindowHandle)) ShowWindow(window.WindowHandle,9);
                            window.SendWebMessage(JsonSerializer.Serialize(new { kind="closing" }));
                        }
                        return true;
                    }
                    closed=true;
                    if(native) { WindowFrame.Remember(window.WindowHandle,ui); ui.Save(install); }
                    return false;
                });
                window.Load(html); window.WaitForClose();
                if(spoke) return 0;
                if(failed!=null) full.Stop(failed.GetType().Name+": "+failed.GetBaseException().Message);
                else if(gaveUp && without) full.Stop("WebView2 had no browser process for "+WithoutBrowser.TotalSeconds+" seconds");
                else if(gaveUp) full.Stop("the page did not answer within "+Patience.TotalSeconds+" seconds");
                else if(ticks*Tick>=EmptyFor.TotalMilliseconds) full.Stop("the window was closed while still empty, after "+ticks*Tick/1000+" seconds");
                // Nobody closed it: the launcher must not just vanish.
                else if(!closed) full.Stop("the window ended by itself");
                return 0;
            } catch(Exception e) when(!spoke && !(e is OutOfMemoryException)) {
                full.Stop(e.GetType().Name+": "+e.GetBaseException().Message);
                return 1;
            } finally {
                FullSetup.Opened(opening);
                watch.Dispose();
                backend?.Dispose();
                if(!full.Fine) {
                    // The classic window's lists draw themselves, and its message loop must not find
                    // the message that ended this one.
                    DarkCombo.Headless=false;
                    EndBrowser();
                    while(PeekMessage(out _,IntPtr.Zero,0x12,0x12,1)) { }
                }
                try { Directory.Delete(session,true); } catch(IOException) { } catch(UnauthorizedAccessException) { }
            }
        }
    }
}
