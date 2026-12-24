using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace Liveleek {
    /// A combo box drawn whole: a rounded dark field, the value, a violet chevron, a cyan edge on
    /// hover and focus (the native frame and its white arrow button are painted over). Editable
    /// ones keep their edit field; only the frame and button around it are drawn.
    internal sealed class DarkCombo : ComboBox {
        bool hover;
        internal void WebCommit() { OnSelectionChangeCommitted(EventArgs.Empty); }
        /// Set by the web window's hidden logic host (1.3.58): its combos are never shown, and
        /// an owner-drawn combo's ItemHeight makes WinForms create the native window at once
        /// (about 5 ms each, and again for every style set after it: 250 ms for the Settings page).
        internal static bool Headless;
        public DarkCombo() {
            if(Headless) { MaxDropDownItems=9; BackColor=Theme.Input; ForeColor=Theme.Text; return; }
            DrawMode=DrawMode.OwnerDrawFixed;
            // Its row height is set in OnHandleCreated: set here, it makes the native window at once, and
            // again for every property after it.
            MaxDropDownItems=9;
            BackColor=Theme.Input; ForeColor=Theme.Text;
            FlatStyle=FlatStyle.Flat;
        }
        // No native frame: without WS_BORDER and WS_EX_CLIENTEDGE there is no sunken grey edge for
        // Windows to redraw over the rounded field (a square box on its top and left edges).
        protected override CreateParams CreateParams {
            get {
                var p=base.CreateParams;
                p.Style&=~0x00800000;    // WS_BORDER
                p.ExStyle&=~0x00000200;  // WS_EX_CLIENTEDGE
                return p;
            }
        }
        protected override void OnDrawItem(DrawItemEventArgs e) {
            bool selected=(e.State & DrawItemState.Selected)!=0 && (e.State & DrawItemState.ComboBoxEdit)==0;
            string text=e.Index>=0 && e.Index<Items.Count ? GetItemText(Items[e.Index]) : Text;
            using(var fill=new SolidBrush(selected?Color.FromArgb(58,40,88):Theme.Input))
                e.Graphics.FillRectangle(fill,e.Bounds);
            if((e.State & DrawItemState.ComboBoxEdit)==0) {
                using(var line=new Pen(Theme.Line))
                    e.Graphics.DrawLine(line,e.Bounds.Left+10,e.Bounds.Bottom-1,e.Bounds.Right-10,e.Bounds.Bottom-1);
                if(selected) using(var accent=new SolidBrush(Theme.Cyan))
                    e.Graphics.FillRectangle(accent,e.Bounds.Left+2,e.Bounds.Top+6,2,e.Bounds.Height-12);
            }
            var bounds=e.Bounds; bounds.Inflate(-Px(9),0);
            TextRenderer.DrawText(e.Graphics,text,Font,bounds,selected?Theme.Cyan:Enabled?Theme.Text:Theme.Muted,
                TextFormatFlags.Left|TextFormatFlags.VerticalCenter|TextFormatFlags.EndEllipsis);
        }
        protected override void OnMouseEnter(EventArgs e) { hover=true; Invalidate(); base.OnMouseEnter(e); }
        protected override void OnMouseLeave(EventArgs e) { hover=false; Invalidate(); base.OnMouseLeave(e); }
        protected override void OnGotFocus(EventArgs e) { Invalidate(); base.OnGotFocus(e); }
        protected override void OnLostFocus(EventArgs e) { Invalidate(); base.OnLostFocus(e); }
        protected override void OnDropDown(EventArgs e) { base.OnDropDown(e); StyleDropDown(); Invalidate(); }
        protected override void OnDropDownClosed(EventArgs e) { Invalidate(); base.OnDropDownClosed(e); }
        // Windows selects an editable combo's text whenever it is made or resized: a bright band on
        // every one that is not being typed in.
        [DllImport("uxtheme.dll",CharSet=CharSet.Unicode)] static extern int SetWindowTheme(IntPtr hwnd,string app,string idList);
        protected override void OnHandleCreated(EventArgs e) {
            base.OnHandleCreated(e);
            // No visual style on the field itself: the themed combo draws its border and state fades
            // later than WM_PAINT (a light line on the top and left edges of the rounded field).
            // Its drop-down list keeps the dark theme for its scroll bar.
            SetWindowTheme(Handle,"","");
            Shape();
            var info=new COMBOBOXINFO { cbSize=Marshal.SizeOf(typeof(COMBOBOXINFO)) };
            if(GetComboBoxInfo(Handle,ref info) && info.hwndList!=IntPtr.Zero) SetWindowTheme(info.hwndList,"DarkMode_Explorer",null);
            if(!Headless && ItemHeight!=Px(30)) ItemHeight=Px(30);
            PlaceEdit();
            ClearSelection();
        }
        protected override void OnResize(EventArgs e) { base.OnResize(e); Shape(); ClearSelection(); }
        protected override void OnDpiChangedAfterParent(EventArgs e) { base.OnDpiChangedAfterParent(e); if(!Headless) { ItemHeight=Px(30); PlaceEdit(); } }
        int Px(int at96) { return (int)Math.Round(at96*Theme.Scale(this)); }
        /// Windows gives the edit field of an editable combo the whole field and writes at its top left
        /// edge. Here it is as high as its text, in the middle, and starts where a list's value does.
        void PlaceEdit() {
            if(!IsHandleCreated || DropDownStyle==ComboBoxStyle.DropDownList) return;
            var info=new COMBOBOXINFO { cbSize=Marshal.SizeOf(typeof(COMBOBOXINFO)) };
            if(!GetComboBoxInfo(Handle,ref info) || info.hwndItem==IntPtr.Zero) return;
            int height=TextRenderer.MeasureText("Ag",Font).Height, left=Px(10);
            const uint NoZOrder=0x04, NoActivate=0x10;
            SetWindowPos(info.hwndItem,IntPtr.Zero,left,(ClientSize.Height-height)/2,Math.Max(1,ClientSize.Width-left-Px(28)),height,NoZOrder|NoActivate);
        }
        [DllImport("gdi32.dll")] static extern IntPtr CreateRoundRectRgn(int left,int top,int right,int bottom,int w,int h);
        [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr handle);
        [DllImport("gdi32.dll")] static extern int SetTextColor(IntPtr dc,int color);
        [DllImport("gdi32.dll")] static extern int SetBkColor(IntPtr dc,int color);
        [DllImport("gdi32.dll")] static extern int SetDCBrushColor(IntPtr dc,int color);
        [DllImport("gdi32.dll")] static extern IntPtr GetStockObject(int which);
        [DllImport("user32.dll")] static extern int SetWindowRgn(IntPtr hwnd,IntPtr region,bool redraw);
        // The region clips native square corners. Windows owns the region after successful SetWindowRgn.
        void Shape() {
            if(!IsHandleCreated || Width<4 || Height<4) return;
            var region=CreateRoundRectRgn(0,0,Width,Height,Px(12),Px(12));
            if(region!=IntPtr.Zero && SetWindowRgn(Handle,region,true)==0) DeleteObject(region);
        }
        protected override void OnLeave(EventArgs e) { base.OnLeave(e); ClearSelection(); }
        void ClearSelection() {
            if(IsDisposed || Disposing || !IsHandleCreated || DropDownStyle==ComboBoxStyle.DropDownList || ContainsFocus) return;
            try { BeginInvoke(new Action(()=>{ if(!IsDisposed && IsHandleCreated && !ContainsFocus) SelectionLength=0; })); }
            catch(InvalidOperationException) { /* handle destroyed while the page was closing */ }
        }

        [StructLayout(LayoutKind.Sequential)] struct RECT { public int Left,Top,Right,Bottom; }
        [StructLayout(LayoutKind.Sequential)] struct COMBOBOXINFO {
            public int cbSize; public RECT rcItem, rcButton; public int stateButton; public IntPtr hwndCombo, hwndItem, hwndList;
        }
        [DllImport("user32.dll")] static extern bool GetComboBoxInfo(IntPtr hwnd,ref COMBOBOXINFO info);
        [DllImport("user32.dll")] static extern IntPtr GetWindowDC(IntPtr hwnd);
        [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr hwnd,int message,IntPtr wparam,IntPtr lparam);
        [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr hwnd,IntPtr dc);
        [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd,out RECT rect);

        [DllImport("user32.dll",EntryPoint="GetWindowLongW")] static extern int GetWindowStyle(IntPtr window,int index);
        [DllImport("user32.dll",EntryPoint="SetWindowLongW")] static extern int SetWindowStyle(IntPtr window,int index,int value);
        [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window,IntPtr after,int x,int y,int w,int h,uint flags);

        void StyleDropDown() {
            var info=new COMBOBOXINFO { cbSize=Marshal.SizeOf(typeof(COMBOBOXINFO)) };
            if(!GetComboBoxInfo(Handle,ref info) || info.hwndList==IntPtr.Zero) return;
            var list=info.hwndList;
            const int Style=-16, ExtendedStyle=-20;
            const int Border=0x00800000, ClientEdge=0x00000200, WindowEdge=0x00000100;
            int style=GetWindowStyle(list,Style), extended=GetWindowStyle(list,ExtendedStyle);
            if((style&Border)!=0 || (extended&(ClientEdge|WindowEdge))!=0) {
                SetWindowStyle(list,Style,style&~Border);
                SetWindowStyle(list,ExtendedStyle,extended&~(ClientEdge|WindowEdge));
                const uint NoSize=0x01, NoMove=0x02, NoZOrder=0x04, NoActivate=0x10, FrameChanged=0x20;
                SetWindowPos(list,IntPtr.Zero,0,0,0,0,NoSize|NoMove|NoZOrder|NoActivate|FrameChanged);
            }
        }

        protected override void WndProc(ref Message message) {
            const int Paint=0x000F, NcPaint=0x0085, Print=0x0317, PrintClient=0x0318;
            if((message.Msg==Print || message.Msg==PrintClient) && message.WParam!=IntPtr.Zero) {
                using(var g=Graphics.FromHdc(message.WParam)) PaintField(g,true);
                message.Result=IntPtr.Zero;
                return;
            }
            // WM_CTLCOLORSTATIC: the edit field of a disabled combo asks for its colours; Windows' own is white.
            if(message.Msg==0x138 && !Headless) {
                SetTextColor(message.WParam,ColorTranslator.ToWin32(Theme.Muted)); SetBkColor(message.WParam,ColorTranslator.ToWin32(Theme.Input)); SetDCBrushColor(message.WParam,ColorTranslator.ToWin32(Theme.Input));
                message.Result=GetStockObject(18); return;   // DC_BRUSH
            }
            if(message.Msg!=NcPaint) base.WndProc(ref message);
            else message.Result=IntPtr.Zero;
            // WM_SETFONT, WM_WINDOWPOSCHANGED, CB_SETITEMHEIGHT: Windows has put the edit field back.
            if(message.Msg==0x30 || message.Msg==0x47 || message.Msg==0x153) PlaceEdit();
            if(message.Msg==Paint || message.Msg==NcPaint) {
                if(!IsHandleCreated) return;
                IntPtr dc=GetWindowDC(Handle);
                if(dc!=IntPtr.Zero) {
                    try { using(var g=Graphics.FromHdc(dc)) PaintField(g,false); }
                    finally { ReleaseDC(Handle,dc); }
                }
            }
        }
        void PaintField(Graphics g,bool printing) {
            // In window coordinates.
            RECT window;
            if(!IsHandleCreated || !GetWindowRect(Handle,out window)) return;
            var all=new Rectangle(0,0,window.Right-window.Left,window.Bottom-window.Top);
            if(all.Width<4||all.Height<4) return;
            bool list=DropDownStyle==ComboBoxStyle.DropDownList;
            if(!list && !printing) {
                // Leave the edit field to itself.
                var info=new COMBOBOXINFO { cbSize=Marshal.SizeOf(typeof(COMBOBOXINFO)) };
                // (Where it is, not rcItem, which is where Windows would have it.)
                if(GetComboBoxInfo(Handle,ref info) && info.hwndItem!=IntPtr.Zero && GetWindowRect(info.hwndItem,out RECT edit)) {
                    var item=Rectangle.FromLTRB(edit.Left-window.Left,edit.Top-window.Top,edit.Right-window.Left,edit.Bottom-window.Top);
                    g.ExcludeClip(item);
                }
            }
            // Before smoothing is on: smoothed, the fill covers the first row and column by half only,
            // and the native edge shone through at the top and the left.
            using(var back=new SolidBrush(Theme.Backing(this))) g.FillRectangle(back,all);
            g.SmoothingMode=SmoothingMode.AntiAlias;
            var field=new Rectangle(1,1,all.Width-3,all.Height-3);
            bool hot=Enabled && (hover||Focused||ContainsFocus||DroppedDown);
            using(var path=Theme.Round(field,Px(6)))
            using(var fill=new SolidBrush(Theme.Input))
            using(var edge=new Pen(Focused||ContainsFocus||DroppedDown?Theme.Cyan:hot?Theme.Violet:Theme.Frame)) {
                g.FillPath(fill,path);
                g.DrawPath(edge,path);
            }
            int button=Math.Min(Px(26),all.Height);
            if(list || printing) {
                var text=new Rectangle(Px(10),0,Math.Max(0,all.Width-button-Px(12)),all.Height);
                TextRenderer.DrawText(g,Text,Font,text,Enabled?Theme.Text:Theme.Muted,
                    TextFormatFlags.Left|TextFormatFlags.VerticalCenter|TextFormatFlags.EndEllipsis);
            }
            float z=Theme.Scale(this), cx=all.Width-button/2f-2*z, cy=all.Height/2f;
            using(var chevron=new Pen(Enabled?(DroppedDown||Focused?Theme.Cyan:Theme.Violet):Theme.Muted,1.8f*z) { StartCap=LineCap.Round, EndCap=LineCap.Round, LineJoin=LineJoin.Round })
                g.DrawLines(chevron,new[]{ new PointF(cx-4.5f*z,cy-2*z), new PointF(cx,cy+2.5f*z), new PointF(cx+4.5f*z,cy-2*z) });
        }
    }

    /// A rounded dark frame around a borderless text or number box: the native white border is
    /// replaced by the dashboard's, cyan while the box has focus.
    internal sealed class InputFrame : Panel {
        public InputFrame(Control inner) {
            SetStyle(ControlStyles.SupportsTransparentBackColor|ControlStyles.ResizeRedraw|ControlStyles.OptimizedDoubleBuffer,true);
            Padding=new Padding(10,7,8,5);
            BackColor=Theme.Card;
            inner.Dock=DockStyle.Fill;
            inner.BackColor=Theme.Input;
            inner.Margin=Padding.Empty;
            Controls.Add(inner);
            Height=inner.PreferredSize.Height+Padding.Vertical+2;
            inner.GotFocus+=(s,e)=>Invalidate();
            inner.LostFocus+=(s,e)=>Invalidate();
            line=!DarkCombo.Headless && !(inner is TextBox box && box.Multiline) ? inner : null;
        }
        readonly Control line;
        /// One line of text stands in the middle, however high its row is.
        protected override void OnLayout(LayoutEventArgs e) {
            if(line!=null) {
                int top=Math.Max(2,(Height-line.PreferredSize.Height+1)/2);
                if(Padding.Top!=top) { Padding=new Padding(Padding.Left,top,Padding.Right,2); return; }   // laid out again
            }
            base.OnLayout(e);
        }
        protected override void OnPaintBackground(PaintEventArgs e) {
            if(Width<3||Height<3) return;
            var g=e.Graphics;
            using(var back=new SolidBrush(Theme.Backing(this))) g.FillRectangle(back,ClientRectangle);
            g.SmoothingMode=SmoothingMode.AntiAlias;
            var field=new Rectangle(0,0,Width-1,Height-1);
            using(var path=Theme.Round(field,6))
            using(var fill=new SolidBrush(Theme.Input))
            using(var edge=new Pen(ContainsFocus?Theme.Cyan:Theme.Frame)) {
                g.FillPath(fill,path);
                g.DrawPath(edge,path);
            }
        }
    }
}
