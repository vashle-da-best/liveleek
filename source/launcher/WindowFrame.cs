using System;
using System.Drawing;
using System.Linq;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace Liveleek {
    /// The web window's frame (1.3.58).
    ///
    /// Why it did not resize before: Photino.Native 4.0.22 creates a chromeless window with the
    /// bare WS_POPUP style (Photino.Windows.cpp, CreateWindowEx), adds no WS_THICKFRAME for
    /// SetResizable(true), answers no WM_NCHITTEST, and the WebView covers the whole client area.
    /// So Windows had no sizing border to offer and nothing in the page asked for one.
    ///
    /// What this does instead: the window gets the ordinary frame styles back, and
    /// WM_NCCALCSIZE gives the caption's height to the page (the left, right and bottom borders
    /// stay Windows' own invisible sizing borders). Edges and corners, snapping, the system menu,
    /// Win+arrows, the shadow and Windows 11's round corners are then all Windows' own. Only the
    /// top edge and the title bar belong to the page, which asks for a move or a top resize with
    /// WM_NCLBUTTONDOWN (WebHost.WindowCommand).
    ///
    /// Not seen on a screen by its author: checked by measurement on a hidden window (styles,
    /// client rectangle, hit tests, smallest size, remembered place: see Bench and the release
    /// notes). "classicWindow": true in liveleek-ui.json puts the old window back.
    internal static class WindowFrame {
        /// Smallest visible size, in pixels at 100% scaling.
        internal const int MinWidth=820, MinHeight=540;
        const int Style=-16, Procedure=-4, BackgroundBrush=-10;
        const long ThickFrame=0x00040000, Caption=0x00C00000, SystemMenu=0x00080000, MinimizeBox=0x00020000, MaximizeBox=0x00010000;
        const uint NoSize=1, NoMove=2, NoZOrder=4, NoActivate=0x10, FrameChanged=0x20;
        const uint DpiChanged=0x02E0, NcCalcSize=0x83, GetMinMaxInfo=0x24, WindowPosChanged=0x47, EraseBackground=0x14, Paint=0x0F, NcHitTest=0x84;
        // #100e1c, the page's own background, as a COLORREF (0x00BBGGRR).
        const int Backdrop=0x001C0E10, Border=0x00724155;

        delegate IntPtr WindowProcedure(IntPtr hwnd,uint message,IntPtr wparam,IntPtr lparam);
        [StructLayout(LayoutKind.Sequential)] internal struct Rect { public int Left,Top,Right,Bottom; }
        [StructLayout(LayoutKind.Sequential)]
        struct PaintStruct {
            public IntPtr Device; public int Erase; public Rect Area; public int Restore, Update;
            [MarshalAs(UnmanagedType.ByValArray,SizeConst=32)] public byte[] Reserved;
        }
        [DllImport("user32.dll",EntryPoint="SetWindowLongPtrW")] static extern IntPtr SetWindowLongPtr(IntPtr hwnd,int index,IntPtr value);
        [DllImport("user32.dll",EntryPoint="GetWindowLongPtrW")] static extern IntPtr GetWindowLongPtr(IntPtr hwnd,int index);
        [DllImport("user32.dll",EntryPoint="SetClassLongPtrW")] static extern IntPtr SetClassLongPtr(IntPtr hwnd,int index,IntPtr value);
        [DllImport("user32.dll",EntryPoint="CallWindowProcW")] static extern IntPtr CallWindowProc(IntPtr previous,IntPtr hwnd,uint message,IntPtr wparam,IntPtr lparam);
        [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr hwnd,uint message,IntPtr wparam,IntPtr lparam);
        [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr hwnd,IntPtr after,int x,int y,int width,int height,uint flags);
        [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd,out Rect rect);
        [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hwnd,out Rect rect);
        [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr hwnd,ref Point point);
        [DllImport("user32.dll")] static extern bool IsZoomed(IntPtr hwnd);
        [DllImport("user32.dll")] static extern bool IsIconic(IntPtr hwnd);
        [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr hwnd);
        [DllImport("user32.dll")] static extern uint GetDpiForSystem();
        [StructLayout(LayoutKind.Sequential)] struct MonitorInfo { public int Size; public Rect Monitor, Work; public uint Flags; }
        [StructLayout(LayoutKind.Sequential)] struct WindowPlacement { public int Length; public uint Flags, Show; public Point Minimized, Maximized; public Rect Normal; }
        [DllImport("user32.dll")] static extern IntPtr MonitorFromRect(ref Rect rect,uint flags);
        [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr hwnd,uint flags);
        [DllImport("user32.dll",EntryPoint="GetMonitorInfoW")] static extern bool GetMonitorInfo(IntPtr monitor,ref MonitorInfo info);
        [DllImport("shcore.dll")] static extern int GetDpiForMonitor(IntPtr monitor,int type,out uint x,out uint y);
        [DllImport("user32.dll")] static extern bool GetWindowPlacement(IntPtr hwnd,ref WindowPlacement placement);
        [DllImport("user32.dll")] static extern int GetSystemMetricsForDpi(int index,uint dpi);
        [DllImport("user32.dll")] static extern bool InvalidateRect(IntPtr hwnd,IntPtr rect,bool erase);
        [DllImport("user32.dll")] static extern IntPtr BeginPaint(IntPtr hwnd,out PaintStruct paint);
        [DllImport("user32.dll")] static extern bool EndPaint(IntPtr hwnd,ref PaintStruct paint);
        [DllImport("user32.dll")] static extern int FillRect(IntPtr device,ref Rect rect,IntPtr brush);
        [DllImport("gdi32.dll")] static extern IntPtr CreateSolidBrush(int color);
        [DllImport("dwmapi.dll")] static extern int DwmSetWindowAttribute(IntPtr hwnd,int attribute,ref int value,int size);

        // Kept for the life of the process: Windows calls the delegate through a raw pointer.
        static WindowProcedure hook;
        static IntPtr previous, brush;
        static Rect normal;
        internal static bool Attached { get; private set; }

        /// The sizing border's thickness on one side, for a monitor at this scaling.
        static int Border1(uint dpi) { return GetSystemMetricsForDpi(32,dpi)+GetSystemMetricsForDpi(92,dpi); }

        /// The smallest outer size: 820 x 540 at this scaling and the invisible borders, but never
        /// more than the screen has room for (1080p at 200% scaling has less than 540 lines).
        static Size Smallest(uint dpi,int frame,Size work) {
            return new Size(Math.Min((int)(MinWidth*dpi/96.0),work.Width)+2*frame,Math.Min((int)(MinHeight*dpi/96.0),work.Height)+frame);
        }
        static uint DpiOf(Rectangle area) {
            var rect=new Rect { Left=area.Left, Top=area.Top, Right=area.Right, Bottom=area.Bottom };
            try { if(GetDpiForMonitor(MonitorFromRect(ref rect,2),0,out uint x,out uint _)==0 && x>0) return x; }
            catch(DllNotFoundException) { } catch(EntryPointNotFoundException) { }
            return GetDpiForSystem();
        }
        /// Where the window opens: where it was, if it can still be reached there; else centred.
        internal static Rectangle Placement(UiState ui) {
            return Placement(ui,Screen.AllScreens.Select(s=>s.WorkingArea).ToArray(),Screen.PrimaryScreen.WorkingArea,DpiOf,Border1);
        }
        /// `screens` are the parts of the screens that windows may use.
        internal static Rectangle Placement(UiState ui,Rectangle[] screens,Rectangle primary,Func<Rectangle,uint> scaling,Func<uint,int> border) {
            if(ui.Width>0 && ui.Height>0) {
                var saved=new Rectangle(ui.Left,ui.Top,ui.Width,ui.Height);
                Func<Rectangle,Rectangle,long> shared=(a,b)=>{ var both=Rectangle.Intersect(a,b); return (long)both.Width*both.Height; };
                // The screen that holds most of it decides the size it may have.
                var on=screens.OrderByDescending(s=>shared(saved,s)).First();
                var seen=Rectangle.Intersect(saved,on);
                if(seen.Width>=160 && seen.Height>=80) {
                    uint dpi=scaling(on);
                    int frame=border(dpi);
                    // A monitor swapped for a smaller one: never larger than the screen it is on.
                    // And never smaller than the frame allows (a file edited by hand).
                    var least=Smallest(dpi,frame,on.Size);
                    saved.Width=Math.Max(Math.Min(saved.Width,on.Width+2*frame),least.Width);
                    saved.Height=Math.Max(Math.Min(saved.Height,on.Height+frame),least.Height);
                    // The title bar is what the window is moved by, and its right end closes it. If
                    // too little of it is on a screen (one that was above or beside it is gone, or
                    // has fewer pixels now), the window moves into the one it is on.
                    var bar=new Rectangle(saved.Left+frame,saved.Top,saved.Width-2*frame,(int)(43*dpi/96.0));
                    int button=(int)(46*dpi/96.0);
                    var close=new Rectangle(bar.Right-button,bar.Top,button,bar.Height);
                    Func<Rectangle,int,bool> seenOn=(what,width)=>screens.Any(s=>{ var part=Rectangle.Intersect(what,s); return part.Width>=width && part.Height*2>=what.Height; });
                    if(!seenOn(bar,160) || !seenOn(close,button/2)) {
                        saved.X=Math.Max(on.Left-frame,Math.Min(saved.X,on.Right+frame-saved.Width));
                        saved.Y=Math.Max(on.Top,Math.Min(saved.Y,on.Bottom+frame-saved.Height));
                    }
                    return saved;
                }
            }
            uint there=scaling(primary);
            int edge=border(there);
            double scale=there/96.0;
            int width=Math.Min((int)(1240*scale),primary.Width), height=Math.Min((int)(760*scale),primary.Height);
            int left=primary.Left+(primary.Width-width)/2, top=primary.Top+(primary.Height-height)/2;
            // The outer rectangle holds the invisible borders left, right and below the picture.
            return Rectangle.FromLTRB(left-edge,top,left+width+edge,top+height+edge);
        }

        /// Gives the window its frame. False (and nothing changed) if Windows refuses.
        internal static bool Attach(IntPtr hwnd) {
            if(hwnd==IntPtr.Zero || Attached) return Attached;
            try {
                brush=CreateSolidBrush(Backdrop);
                hook=Hook;
                previous=SetWindowLongPtr(hwnd,Procedure,Marshal.GetFunctionPointerForDelegate(hook));
                if(previous==IntPtr.Zero) return false;
                Attached=true;
                GetWindowRect(hwnd,out normal);
                long style=GetWindowLongPtr(hwnd,Style).ToInt64() | ThickFrame | Caption | SystemMenu | MinimizeBox | MaximizeBox;
                SetWindowLongPtr(hwnd,Style,(IntPtr)style);
                if(brush!=IntPtr.Zero) SetClassLongPtr(hwnd,BackgroundBrush,brush);
                SetWindowPos(hwnd,IntPtr.Zero,0,0,0,0,NoSize|NoMove|NoZOrder|NoActivate|FrameChanged);
                // Dark frame, round corners and the brand's border colour where Windows has them
                // (Windows 11; each call is refused harmlessly on Windows 10).
                int on=1, round=2, border=Border;
                DwmSetWindowAttribute(hwnd,20,ref on,4);
                DwmSetWindowAttribute(hwnd,33,ref round,4);
                DwmSetWindowAttribute(hwnd,34,ref border,4);
                InvalidateRect(hwnd,IntPtr.Zero,true);
                return true;
            } catch(EntryPointNotFoundException) { return Attached; }
              catch(DllNotFoundException) { return Attached; }
        }

        static IntPtr Hook(IntPtr hwnd,uint message,IntPtr wparam,IntPtr lparam) {
            switch(message) {
                case NcCalcSize:
                    if(wparam==IntPtr.Zero) break;
                    // The first rectangle is the proposed window; Windows turns it into the client
                    // area by taking the caption and the borders off. The top is given back.
                    int top=Marshal.ReadInt32(lparam,4);
                    CallWindowProc(previous,hwnd,message,wparam,lparam);
                    // Maximised, the borders hang off the monitor on every side, the top one too.
                    if(IsZoomed(hwnd)) top+=Border1(GetDpiForWindow(hwnd));
                    Marshal.WriteInt32(lparam,4,top);
                    return IntPtr.Zero;
                case GetMinMaxInfo: {
                    IntPtr result=CallWindowProc(previous,hwnd,message,wparam,lparam);
                    uint dpi=GetDpiForWindow(hwnd);
                    var info=new MonitorInfo { Size=Marshal.SizeOf<MonitorInfo>() };
                    var work=GetMonitorInfo(MonitorFromWindow(hwnd,2),ref info) ? new Size(info.Work.Right-info.Work.Left,info.Work.Bottom-info.Work.Top) : new Size(Int32.MaxValue/2,Int32.MaxValue/2);
                    var least=Smallest(dpi,Border1(dpi),work);
                    // MINMAXINFO.ptMinTrackSize (offsets 24 and 28).
                    Marshal.WriteInt32(lparam,24,least.Width);
                    Marshal.WriteInt32(lparam,28,least.Height);
                    return result;
                }
                // Moved to a screen with other scaling: the size Windows proposes, so that the
                // page keeps its room instead of its pixels.
                case DpiChanged: {
                    var to=Marshal.PtrToStructure<Rect>(lparam);
                    SetWindowPos(hwnd,IntPtr.Zero,to.Left,to.Top,to.Right-to.Left,to.Bottom-to.Top,NoZOrder|NoActivate);
                    return IntPtr.Zero;
                }
                case WindowPosChanged:
                    if(!IsZoomed(hwnd) && !IsIconic(hwnd)) GetWindowRect(hwnd,out normal);
                    break;
                // The page's own colour behind the WebView: no white band while a resize is ahead
                // of the page, and none before the page's first picture.
                case EraseBackground: {
                    if(brush==IntPtr.Zero || !GetClientRect(hwnd,out var client)) break;
                    FillRect(wparam,ref client,brush);
                    return (IntPtr)1;
                }
                case Paint: {
                    if(brush==IntPtr.Zero) break;
                    IntPtr device=BeginPaint(hwnd,out var paint);
                    if(device!=IntPtr.Zero) FillRect(device,ref paint.Area,brush);
                    EndPaint(hwnd,ref paint);
                    return IntPtr.Zero;
                }
            }
            return CallWindowProc(previous,hwnd,message,wparam,lparam);
        }

        /// The place to open at next time.
        internal static void Remember(IntPtr hwnd,UiState ui) {
            if(!Attached || hwnd==IntPtr.Zero) return;
            if(!IsZoomed(hwnd) && !IsIconic(hwnd)) GetWindowRect(hwnd,out normal);
            if(normal.Right-normal.Left<=0 || normal.Bottom-normal.Top<=0) return;
            ui.Left=normal.Left; ui.Top=normal.Top; ui.Width=normal.Right-normal.Left; ui.Height=normal.Bottom-normal.Top;
            // A minimised window is not "zoomed", but Windows knows whether it goes back to that;
            // the launcher minimises itself at every game start.
            ui.Maximized=IsZoomed(hwnd);
            if(IsIconic(hwnd)) {
                var placement=new WindowPlacement { Length=Marshal.SizeOf<WindowPlacement>() };
                ui.Maximized=GetWindowPlacement(hwnd,ref placement) && (placement.Flags & 2)!=0; // WPF_RESTORETOMAXIMIZED
            }
        }

        /// Bench: what Windows says about the frame, read from the window itself. The window may be
        /// hidden; nothing here shows it. `place` moves it first (to test that the place is kept).
        internal static object Facts(IntPtr hwnd,string place) {
            if(hwnd==IntPtr.Zero) return null;
            const uint flags=NoZOrder|NoActivate;
            if(!String.IsNullOrEmpty(place)) {
                string[] p=place.Split(',');
                SetWindowPos(hwnd,IntPtr.Zero,Int32.Parse(p[0]),Int32.Parse(p[1]),Int32.Parse(p[2]),Int32.Parse(p[3]),flags);
            }
            GetWindowRect(hwnd,out var w); GetClientRect(hwnd,out var c);
            var origin=new Point(0,0); ClientToScreen(hwnd,ref origin);
            Func<int,int,int> hit=(x,y)=>(int)SendMessage(hwnd,NcHitTest,IntPtr.Zero,(IntPtr)(((y & 0xFFFF)<<16) | (x & 0xFFFF)));
            int midX=(w.Left+w.Right)/2, midY=(w.Top+w.Bottom)/2;
            var hits=new {
                left=hit(w.Left+2,midY), right=hit(w.Right-3,midY), bottom=hit(midX,w.Bottom-3),
                bottomLeft=hit(w.Left+2,w.Bottom-3), bottomRight=hit(w.Right-3,w.Bottom-3),
                leftAtTop=hit(w.Left+2,w.Top+2), rightAtTop=hit(w.Right-3,w.Top+2), middle=hit(midX,midY)
            };
            SetWindowPos(hwnd,IntPtr.Zero,0,0,200,150,flags|NoMove);
            GetWindowRect(hwnd,out var small);
            SetWindowPos(hwnd,IntPtr.Zero,0,0,w.Right-w.Left,w.Bottom-w.Top,flags|NoMove);
            uint dpi=GetDpiForWindow(hwnd);
            return new {
                attached=Attached, style=GetWindowLongPtr(hwnd,Style).ToInt64().ToString("X8"), dpi, border=Border1(dpi),
                window=new[]{w.Left,w.Top,w.Right-w.Left,w.Bottom-w.Top},
                clientAt=new[]{origin.X-w.Left,origin.Y-w.Top}, client=new[]{c.Right,c.Bottom},
                hits, smallest=new[]{small.Right-small.Left,small.Bottom-small.Top}
            };
        }
    }
}
