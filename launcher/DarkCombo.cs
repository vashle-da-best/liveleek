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
        public DarkCombo() {
            DrawMode=DrawMode.OwnerDrawFixed;
            ItemHeight=30; MaxDropDownItems=9;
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
            var bounds=e.Bounds; bounds.Inflate(-9,0);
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
            // The edit field's text inset like the list's values (EM_SETMARGINS, left margin).
            if(info.hwndItem!=IntPtr.Zero && DropDownStyle!=ComboBoxStyle.DropDownList) SendMessage(info.hwndItem,0xD3,(IntPtr)1,(IntPtr)6);
            ClearSelection();
        }
        protected override void OnResize(EventArgs e) { base.OnResize(e); Shape(); ClearSelection(); }
        [DllImport("gdi32.dll")] static extern IntPtr CreateRoundRectRgn(int left,int top,int right,int bottom,int w,int h);
        [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr handle);
        [DllImport("user32.dll")] static extern int SetWindowRgn(IntPtr hwnd,IntPtr region,bool redraw);
        // The region clips native square corners. Windows owns the region after successful SetWindowRgn.
        void Shape() {
            if(!IsHandleCreated || Width<4 || Height<4) return;
            var region=CreateRoundRectRgn(0,0,Width,Height,12,12);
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
            if(message.Msg!=NcPaint) base.WndProc(ref message);
            else message.Result=IntPtr.Zero;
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
            // In window coordinates: the client area starts `offset` into the window.
            RECT window;
            if(!IsHandleCreated || !GetWindowRect(Handle,out window)) return;
            var all=new Rectangle(0,0,window.Right-window.Left,window.Bottom-window.Top);
            if(all.Width<4||all.Height<4) return;
            var client=PointToScreen(Point.Empty);
            var offset=new Point(client.X-window.Left,client.Y-window.Top);
            bool list=DropDownStyle==ComboBoxStyle.DropDownList;
            if(!list && !printing) {
                // Leave the edit field to itself.
                var info=new COMBOBOXINFO { cbSize=Marshal.SizeOf(typeof(COMBOBOXINFO)) };
                if(GetComboBoxInfo(Handle,ref info)) {
                    var item=Rectangle.FromLTRB(info.rcItem.Left,info.rcItem.Top,info.rcItem.Right,info.rcItem.Bottom);
                    item.Offset(offset);
                    g.ExcludeClip(item);
                }
            }
            g.SmoothingMode=SmoothingMode.AntiAlias;
            using(var back=new SolidBrush(Theme.Backing(this))) g.FillRectangle(back,all);
            var field=new Rectangle(1,1,all.Width-3,all.Height-3);
            bool hot=Enabled && (hover||Focused||ContainsFocus||DroppedDown);
            using(var path=Theme.Round(field,6))
            using(var fill=new SolidBrush(Theme.Input))
            using(var edge=new Pen(Focused||ContainsFocus||DroppedDown?Theme.Cyan:hot?Theme.Violet:Theme.Frame)) {
                g.FillPath(fill,path);
                g.DrawPath(edge,path);
            }
            int button=Math.Min(26,all.Height);
            if(list || printing) {
                var text=new Rectangle(10,0,Math.Max(0,all.Width-button-12),all.Height);
                TextRenderer.DrawText(g,Text,Font,text,Enabled?Theme.Text:Theme.Muted,
                    TextFormatFlags.Left|TextFormatFlags.VerticalCenter|TextFormatFlags.EndEllipsis);
            }
            float cx=all.Width-button/2f-2, cy=all.Height/2f;
            using(var chevron=new Pen(Enabled?(DroppedDown||Focused?Theme.Cyan:Theme.Violet):Theme.Muted,1.8f) { StartCap=LineCap.Round, EndCap=LineCap.Round, LineJoin=LineJoin.Round })
                g.DrawLines(chevron,new[]{ new PointF(cx-4.5f,cy-2), new PointF(cx,cy+2.5f), new PointF(cx+4.5f,cy-2) });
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
