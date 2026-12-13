using System;
using System.Drawing;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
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
        [DllImport("user32.dll")] static extern bool GetCursorPos(out Point point);
        [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr hwnd,IntPtr after,int x,int y,int width,int height,uint flags);
        [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd,out WindowRect rect);
        [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr hwnd);
        [DllImport("user32.dll")] static extern int SetWindowRgn(IntPtr hwnd,IntPtr region,bool redraw);
        [DllImport("gdi32.dll")] static extern IntPtr CreateRoundRectRgn(int left,int top,int right,int bottom,int width,int height);
        [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr region);
        [StructLayout(LayoutKind.Sequential)]
        struct WindowRect { public int Left,Top,Right,Bottom; }
        const uint SystemCommand=0x0112, CloseMessage=0x0010;
        const int Minimize=0xF020, Maximize=0xF030, Restore=0xF120;

        static void ShapeWindow(IntPtr handle) {
            if(handle==IntPtr.Zero || !GetWindowRect(handle,out var rect)) return;
            if(IsZoomed(handle)) { SetWindowRgn(handle,IntPtr.Zero,true); return; }
            int diameter=(int)Math.Round(24*GetDpiForWindow(handle)/96.0);
            IntPtr region=CreateRoundRectRgn(0,0,rect.Right-rect.Left+1,rect.Bottom-rect.Top+1,diameter,diameter);
            if(region!=IntPtr.Zero && SetWindowRgn(handle,region,true)==0) DeleteObject(region);
        }

        static void WindowCommand(IntPtr handle,string action,JsonElement command) {
            if(handle==IntPtr.Zero) return;
            switch(action) {
                case "drag":
                    if(IsZoomed(handle) || !GetCursorPos(out var cursor)) break;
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
        static void Extract(string resource,string path) {
            using var input=Assembly.GetExecutingAssembly().GetManifestResourceStream(resource) ?? throw new InvalidOperationException("Missing resource: "+resource);
            using var output=File.Create(path); input.CopyTo(output);
        }
        static string SkylineDataUri() {
            using var image=Assembly.GetExecutingAssembly().GetManifestResourceStream("Liveleek.Skyline")
                ?? throw new InvalidOperationException("Missing launcher skyline");
            using var bytes=new MemoryStream();
            image.CopyTo(bytes);
            return "data:image/webp;base64,"+Convert.ToBase64String(bytes.ToArray());
        }
        internal static int Run(Install install,Profile profile,string notice) {
            // Native dialogs, timers and the existing async setup handlers must stay on the
            // STA that owns the invisible logic host. Photino pumps Windows messages on it.
            using var backend=new Launcher(install,profile,notice,true);
            SynchronizationContext.SetSynchronizationContext(new WindowsFormsSynchronizationContext());
            string session=Path.Combine(Path.GetTempPath(),"Liveleek-Web-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(session);
            try {
                string html=Path.Combine(session,"index.html"), icon=Path.Combine(session,"Liveleek.ico");
                Extract("Liveleek.Web",html); Extract("Liveleek.Icon",icon);
                string markup=File.ReadAllText(html);
                markup=markup.Replace("</head>", """
                    <style>
                    .hero::before {
                        inset: 0;
                        background-image:
                            linear-gradient(180deg,#169ccc 0%,#6744d4 42%,#a04bfd 69%,#20d4e9 100%),
                            url('__LIVELEEK_SKYLINE__');
                        background-blend-mode: color;
                        background-size: cover;
                        background-position: center 54%;
                        filter: saturate(1.22);
                    }
                    .hero::after {
                        background:
                            linear-gradient(90deg,#110c22 0%,#110c22df 21%,#110c2260 49%,transparent 82%),
                            linear-gradient(0deg,#100e1c 0%,#100e1c94 13%,transparent 48%),
                            linear-gradient(180deg,#110c226e,transparent 31%);
                    }
                    .app { grid-template-rows: 43px minmax(0,1fr); }
                    .app::after {
                        content: ''; position: fixed; inset: 0; z-index: 40; pointer-events: none;
                        border: 1px solid #554172; border-radius: 12px;
                        background: linear-gradient(90deg,#9164e8,#62e9f6 45%,#554172 78%)
                            center top / calc(100% - 24px) 1px no-repeat;
                    }
                    header.titlebar { position: relative; padding: 0 142px 0 18px; user-select: none; }
                    .window-controls { position:absolute; right:1px; top:1px; bottom:0; display:flex; align-items:stretch; }
                    .window-controls button {
                        display:grid; place-items:center; width:44px; border:0; padding:0;
                        background:transparent; color:#c9c1e6; font:16px 'Segoe UI',sans-serif;
                    }
                    .window-controls button:hover { background:#2b2444; color:#fff; }
                    .window-controls button:focus-visible { outline-offset:-4px; }
                    .window-controls button.close:hover { background:#a22e55; }
                    </style></head>
                    """).Replace("__LIVELEEK_SKYLINE__",SkylineDataUri());
                markup=markup.Replace("</header>","<div class='window-controls'><button data-window='minimize' aria-label='Minimize'>−</button><button data-window='maximize' aria-label='Maximize'>□</button><button class='close' data-window='close' aria-label='Close'>×</button></div></header>");
                markup=markup.Replace("</body>", """
                    <script>
                    const sendWindowCommand = (action, position = {}) => {
                        window.external?.sendMessage?.(JSON.stringify({kind: 'window', action, ...position}));
                    };
                    document.querySelectorAll('[data-window]').forEach(button => {
                        button.addEventListener('click', event => {
                            event.stopPropagation();
                            sendWindowCommand(button.dataset.window);
                        });
                    });
                    const titleBar = document.querySelector('header.titlebar');
                    let dragOrigin;
                    let dragScheduled = false;
                    titleBar.addEventListener('pointerdown', event => {
                        if (!event.isPrimary || event.button !== 0 || event.target.closest('button')) return;
                        event.preventDefault();
                        titleBar.setPointerCapture(event.pointerId);
                        dragOrigin = {x: event.clientX, y: event.clientY};
                    });
                    titleBar.addEventListener('pointermove', event => {
                        if (!dragOrigin || !event.isPrimary || dragScheduled) return;
                        dragScheduled = true;
                        requestAnimationFrame(() => {
                            dragScheduled = false;
                            if (dragOrigin) sendWindowCommand('drag', dragOrigin);
                        });
                    });
                    titleBar.addEventListener('pointerup', event => {
                        if (dragOrigin && event.isPrimary && event.target === titleBar
                            && (Math.abs(event.clientX - dragOrigin.x) > 3
                                || Math.abs(event.clientY - dragOrigin.y) > 3)) {
                            sendWindowCommand('drag', dragOrigin);
                        }
                    });
                    titleBar.addEventListener('lostpointercapture', () => {
                        dragOrigin = undefined;
                    });
                    </script></body>
                    """);
                File.WriteAllText(html,markup);
                bool handling=false;
                Rectangle work=Screen.PrimaryScreen.WorkingArea;
                var size=new Size(Math.Min(1200,work.Width),Math.Min(725,work.Height));
                var location=new Point(work.Left+(work.Width-size.Width)/2,work.Top+(work.Height-size.Height)/2);
                var window=new PhotinoWindow().SetTitle(Title).SetChromeless(true)
                    .SetUseOsDefaultLocation(false).SetUseOsDefaultSize(false)
                    .SetLocation(location).SetSize(size)
                    .SetIconFile(icon).SetResizable(true).SetContextMenuEnabled(false).SetDevToolsEnabled(false);
                window.RegisterWindowCreatedHandler((sender,args) => {
                    backend.WebWindowHandle=window.WindowHandle;
                    ShapeWindow(window.WindowHandle);
                });
                window.RegisterSizeChangedHandler((sender,sizeChanged) => ShapeWindow(window.WindowHandle));
                window.RegisterWebMessageReceivedHandler((sender,raw)=> {
                    // Queue after the native WebView callback returns, allowing native dialogs
                    // to pump messages without nesting the WebView callback.
                    if(raw==null || raw.Length>4_000_000) return;
                    backend.BeginInvoke(new Action(()=> {
                        if(backend.IsDisposed) return;
                        bool ownsDispatch=false;
                        try {
                            using var doc=JsonDocument.Parse(raw);
                            backend.WebWindowHandle=window.WindowHandle;
                            if(doc.RootElement.TryGetProperty("kind",out var kind) && kind.GetString()=="window") {
                                if(doc.RootElement.TryGetProperty("action",out var action) && action.ValueKind==JsonValueKind.String)
                                    WindowCommand(backend.WebWindowHandle,action.GetString(),doc.RootElement);
                                return;
                            }
                            if(handling) { window.SendWebMessage(JsonSerializer.Serialize(new { kind="busy" })); return; }
                            ownsDispatch=handling=true;
                            var response=backend.WebDispatch(doc.RootElement);
                            window.SendWebMessage(JsonSerializer.Serialize(response));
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
                    if(!backend.WebRunning && !handling) return false;
                    if(backend.WebWindowHandle!=IntPtr.Zero) ShowWindow(backend.WebWindowHandle,6);
                    return true;
                });
                window.Load(html); window.WaitForClose();
                return 0;
            } finally {
                try { Directory.Delete(session,true); } catch(IOException) { } catch(UnauthorizedAccessException) { }
            }
        }
    }
}
