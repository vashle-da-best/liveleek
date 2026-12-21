using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace Liveleek {
    internal sealed partial class Launcher : Form {
        readonly Install install;
        Profile profile;
        readonly Panel main = new Panel();
        Panel headerPanel, sidebar;
        CaptionButton maximize;
        readonly Label message = new Label();
        readonly Dictionary<string,PillButton> nav = new Dictionary<string,PillButton>();
        readonly Timer timer = new Timer { Interval=500 };
        Process child;
        string logFile, targetScreen, activityText;
        bool positioned, targetBorderless;
        string page = "Play";
        Label status, statusReason, consoleValue, pacingValue, resolutionValue, renderingValue;
        Button play;
        TextBox logView;

        [DllImport("user32.dll")] static extern bool ReleaseCapture();
        [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr window,int message,IntPtr wparam,IntPtr lparam);
        [DllImport("dwmapi.dll")] static extern int DwmSetWindowAttribute(IntPtr window,int attribute,ref int value,int size);
        [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr window,int flags);
        [DllImport("user32.dll")] static extern bool GetMonitorInfo(IntPtr monitor,ref MonitorInfo info);
        [StructLayout(LayoutKind.Sequential)] struct MonitorInfo { public int Size; public NativeRect Monitor, Work; public int Flags; }
        [StructLayout(LayoutKind.Sequential)] struct MinMaxInfo { public Point Reserved, MaxSize, MaxPosition, MinTrack, MaxTrack; }
        [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window,IntPtr after,int x,int y,int w,int h,uint flags);
        [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window,out NativeRect rect);
        [StructLayout(LayoutKind.Sequential)] struct NativeRect { public int Left,Top,Right,Bottom; }

        public Launcher(Install install,Profile profile,string notice, bool webBackend=false) {
            this.install=install; this.profile=profile; this.webBackend=webBackend;
            if(webBackend) {
                Text="Liveleek logic host"; ShowInTaskbar=false; Size=new Size(1200,684);
                main.Dock=DockStyle.Fill; Controls.Add(main); Controls.Add(message);
                message.Text=notice ?? "Launcher ready.";
                var handle=Handle;
                timer.Tick+=Tick; timer.Start();
                Disposed+=(s,e)=>{ timer.Dispose(); controllerTimer.Dispose(); };
                return;
            }
            Text="Liveleek"; AutoScaleMode=AutoScaleMode.Dpi; ClientSize=new Size(1200,684); MinimumSize=new Size(890,650);
            StartPosition=FormStartPosition.CenterScreen;
            BackColor=Theme.Base; ForeColor=Theme.Text; Font=Theme.Font(10);
            DoubleBuffered=true; ResizeRedraw=true;
            // The window's icon from the embedded multi-size icon (ExtractAssociatedIcon gives
            // only 32 px, and the taskbar asks for its own size).
            var iconStream=typeof(Launcher).Assembly.GetManifestResourceStream("Liveleek.Icon");
            if(iconStream!=null) Icon=new Icon(iconStream);
            else {
                var icon=Icon.ExtractAssociatedIcon(Application.ExecutablePath);
                if(icon!=null) Icon=icon;
            }
            // The approved v2 design: compact caption, dedicated brand rail and cinematic home.
            FormBorderStyle=FormBorderStyle.None;
            Padding=new Padding(Edge);
            var header=new Panel { Dock=DockStyle.Top, Height=44, BackColor=Theme.Base };
            headerPanel=header;
            var headerLogo=new PictureBox { Image=Theme.BrandImage, SizeMode=PictureBoxSizeMode.Zoom,
                BackColor=Color.Transparent, Bounds=new Rectangle(18,11,20,20) };
            header.Controls.Add(headerLogo);
            var wordmark=Label("Liveleek  /  Game launcher",7f,false,Theme.Muted);
            wordmark.BackColor=Color.Transparent; wordmark.Bounds=new Rectangle(47,0,270,43);
            wordmark.TextAlign=ContentAlignment.MiddleLeft;
            header.Controls.Add(wordmark);
            sidebar=new Panel { Dock=DockStyle.Left, Width=204, BackColor=Theme.Side };
            var brand=new Panel { Dock=DockStyle.Top, Height=204, BackColor=Theme.Side };
            var brandLogo=new PictureBox { Image=Theme.BrandImage, SizeMode=PictureBoxSizeMode.Zoom,
                BackColor=Color.Transparent, AccessibleName="XII" };
            var brandName=Label("L I V E L E E K",11,true);
            brandName.TextAlign=ContentAlignment.MiddleCenter;
            var brandSub=Label("G a m e  l a u n c h e r",7,false,Theme.Muted);
            brandSub.TextAlign=ContentAlignment.MiddleCenter;
            brand.Controls.AddRange(new Control[]{brandLogo,brandName,brandSub});
            Action placeBrand=()=> {
                int imageHeight=brand.Height<170?67:87;
                int y=brand.Height<170?10:25;
                brandLogo.Bounds=new Rectangle((brand.Width-106)/2,y,106,imageHeight);
                brandName.Bounds=new Rectangle(0,y+imageHeight+1,brand.Width,28);
                brandSub.Bounds=new Rectangle(0,y+imageHeight+29,brand.Width,20);
            };
            brand.Resize+=(s,e)=>placeBrand(); placeBrand();
            var sideFooter=new Panel { Dock=DockStyle.Bottom, Height=78, BackColor=Theme.Side };
            var controllerHint=Label("Controller navigation",8,false,Theme.Muted);
            controllerHint.Bounds=new Rectangle(47,5,151,22);
            var controllerHelp=new ToolTip(); controllerHelp.SetToolTip(controllerHint,"D-pad / stick: move · A: select · B: back · LB / RB: switch page"); Disposed+=(s,e)=>controllerHelp.Dispose();

            var controllerIcon=new LauncherGlyph("Console") { Bounds=new Rectangle(22,3,18,18), ForeColor=Theme.Violet };
            var build=Label("Launcher build",6.5f,false,Theme.Muted);
            build.Bounds=new Rectangle(18,47,86,22);
            var version=Label(BuildIdentity.Version,6.5f,true,Theme.Violet);
            version.Bounds=new Rectangle(104,47,84,22); version.TextAlign=ContentAlignment.MiddleRight;
            sideFooter.Controls.AddRange(new Control[]{controllerIcon,controllerHint,build,version});
            sideFooter.Paint+=(s,e)=> { using(var p=new Pen(Theme.Line)) e.Graphics.DrawLine(p,14,34,sideFooter.Width-14,34); };
            var navigation=new FlowLayoutPanel { Dock=DockStyle.Fill, FlowDirection=FlowDirection.TopDown,
                WrapContents=false, AutoScroll=true, BackColor=Theme.Side, Padding=new Padding(13,0,8,0) };
            Action<string> section=title=> {
                var label=Label(title,7,true,Theme.Muted);
                label.Size=new Size(174,24); label.Padding=new Padding(12,0,0,0);
                label.TextAlign=ContentAlignment.MiddleLeft; label.Margin=new Padding(0,title=="MANAGE"?14:0,0,3);
                navigation.Controls.Add(label);
            };
            section("GAME");
            bool management=false;
            foreach(string name in LauncherPages) {
                if(!management && name!="Play" && name!="Settings") { section("MANAGE"); management=true; }
                var button=Action(name,()=>ShowPage(name));
                button.Navigation=true; button.SideNavigation=true; button.GlyphName=name;
                if(name=="Files") button.DisplayText="Game files";
                button.AutoSize=false; button.MinimumSize=Size.Empty; button.Size=new Size(177,42); button.Font=Theme.Font(8f,true);
                button.Margin=new Padding(0,0,0,4);
                nav.Add(name,button); navigation.Controls.Add(button);
            }
            sidebar.Controls.Add(navigation); sidebar.Controls.Add(sideFooter); sidebar.Controls.Add(brand);
            Theme.DarkScrollBars(navigation);
            sidebar.Resize+=(s,e)=> { brand.Height=sidebar.Height<625?142:204; };
            sidebar.Paint+=(s,e)=> { using(var p=new Pen(Theme.Line)) e.Graphics.DrawLine(p,sidebar.Width-1,0,sidebar.Width-1,sidebar.Height); };
            var caption=new FlowLayoutPanel { Dock=DockStyle.Right, Width=138, WrapContents=false, BackColor=Color.Transparent, Padding=Padding.Empty, Margin=Padding.Empty };
            var close=new CaptionButton(CaptionButton.Kind.Close);
            maximize=new CaptionButton(CaptionButton.Kind.Maximize);
            var minimize=new CaptionButton(CaptionButton.Kind.Minimize);
            foreach(var b in new Control[]{minimize,maximize,close}) { b.Margin=Padding.Empty; b.Height=43; caption.Controls.Add(b); }
            header.Controls.Add(caption);
            header.Controls.Add(new Panel { Dock=DockStyle.Bottom, Height=1, BackColor=Theme.Line });
            // The top bar moves the window; a double click maximises it.
            foreach(Control drag in headerLogo!=null ? new Control[]{header,wordmark,headerLogo} : new Control[]{header,wordmark}) {
                drag.MouseDown+=(s,e)=>{
                    if(e.Button!=MouseButtons.Left) return;
                    if(e.Clicks==2) { WindowState=WindowState==FormWindowState.Maximized?FormWindowState.Normal:FormWindowState.Maximized; return; }
                    ReleaseCapture(); SendMessage(Handle,0xA1,(IntPtr)2,IntPtr.Zero);
                };
            }
            Resize+=(s,e)=>{ if(maximize!=null) maximize.Invalidate(); Padding=new Padding(WindowState==FormWindowState.Maximized?0:Edge); };

            // The footer belongs to the content column, not the full window.
            main.Dock=DockStyle.Fill; main.BackColor=Theme.Base;
            var workspace=new Panel { Dock=DockStyle.Fill, BackColor=Theme.Base };
            var footer=new Panel { Dock=DockStyle.Bottom, Height=33, BackColor=Theme.Side };
            message.BackColor=Color.Transparent; message.Dock=DockStyle.Fill;
            message.Padding=new Padding(8,0,5,0); message.TextAlign=ContentAlignment.MiddleLeft;
            message.Font=Theme.Font(6.75f); message.AutoEllipsis=true;
            message.ForeColor=Theme.Muted; message.Text=notice ?? "Launcher ready.";
            var footBrand=Label("L I V E L E E K  /  X I I",8,true,Theme.Violet);
            footBrand.Dock=DockStyle.Right; footBrand.Width=165; footBrand.TextAlign=ContentAlignment.MiddleRight;
            footBrand.Padding=new Padding(0,0,15,0);
            var footerMark=new Panel { Dock=DockStyle.Left, Width=23 }; footerMark.Controls.Add(new LauncherGlyph("Dot") { Bounds=new Rectangle(15,13,8,8), ForeColor=Theme.Cyan }); footer.Controls.Add(message); footer.Controls.Add(footBrand); footer.Controls.Add(footerMark);
            footer.Controls.Add(new Panel { Dock=DockStyle.Top, Height=1, BackColor=Theme.Line });
            workspace.Controls.Add(main); workspace.Controls.Add(footer);
            Controls.Add(workspace); Controls.Add(sidebar); Controls.Add(header);
            timer.Tick+=Tick; timer.Start();
            FormClosing+=(s,e)=> {
                if(e.CloseReason==CloseReason.UserClosing && Running) {
                    e.Cancel=true; WindowState=FormWindowState.Minimized;
                }
            };
            ShowPage("Play");
            controllerTimer.Tick+=PollController;
            controllerTimer.Start();
            Disposed+=(s,e)=>{ controllerTimer.Dispose(); timer.Dispose(); };
        }

        protected override void OnPaintBackground(PaintEventArgs e) {
            Theme.PaintBackdrop(e.Graphics,ClientSize,
                headerPanel!=null?headerPanel.Bounds:Rectangle.Empty,Rectangle.Empty);
            // A hairline frame, as the window has no Windows frame.
            if(WindowState!=FormWindowState.Maximized)
                using(var pen=new Pen(Theme.Frame)) e.Graphics.DrawRectangle(pen,0,0,ClientSize.Width-1,ClientSize.Height-1);
            if(WindowState!=FormWindowState.Maximized && ClientSize.Width>1) {
                using(var glow=new System.Drawing.Drawing2D.LinearGradientBrush(new Rectangle(0,0,ClientSize.Width,2),Theme.Violet,Theme.Base,0f)) {
                    glow.InterpolationColors=new System.Drawing.Drawing2D.ColorBlend {
                        Positions=new[]{0f,.42f,1f}, Colors=new[]{Theme.Violet,Theme.Cyan,Theme.Frame} };
                    using(var p=new Pen(glow)) e.Graphics.DrawLine(p,1,0,ClientSize.Width-2,0);
                }
            }
        }

        const int Edge=1;
        protected override CreateParams CreateParams {
            get {
                var p=base.CreateParams;
                p.Style|=0x00020000|0x00080000;  // WS_MINIMIZEBOX | WS_SYSMENU: taskbar minimise and restore
                p.ClassStyle|=0x00020000;         // CS_DROPSHADOW
                return p;
            }
        }
        static Icon IconSized(int size) {
            var stream=typeof(Launcher).Assembly.GetManifestResourceStream("Liveleek.Icon");
            return stream==null ? null : new Icon(stream,new Size(size,size));
        }
        Icon bigIcon, smallIcon;
        protected override void OnHandleCreated(EventArgs e) {
            base.OnHandleCreated(e);
            // The taskbar and Alt+Tab take ICON_BIG, the title and small views ICON_SMALL: each its
            // own size from the icon, set on the window directly (WM_SETICON).
            int big=SystemInformation.IconSize.Width, small=SystemInformation.SmallIconSize.Width;
            bigIcon=IconSized(Math.Max(big,48)); smallIcon=IconSized(small);
            if(bigIcon!=null) SendMessage(Handle,0x0080,(IntPtr)1,bigIcon.Handle);
            if(smallIcon!=null) SendMessage(Handle,0x0080,IntPtr.Zero,smallIcon.Handle);
            int round=2;  // Windows 11: DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND (ignored elsewhere)
            DwmSetWindowAttribute(Handle,33,ref round,sizeof(int));
        }
        protected override void WndProc(ref Message m) {
            const int WM_NCHITTEST=0x84, WM_GETMINMAXINFO=0x24;
            if(m.Msg==WM_GETMINMAXINFO) {
                // Maximised: the monitor's work area, not over the taskbar.
                base.WndProc(ref m);
                var monitor=MonitorFromWindow(Handle,2);
                var info=new MonitorInfo { Size=Marshal.SizeOf(typeof(MonitorInfo)) };
                if(GetMonitorInfo(monitor,ref info)) {
                    var mmi=(MinMaxInfo)Marshal.PtrToStructure(m.LParam,typeof(MinMaxInfo));
                    mmi.MaxPosition=new Point(info.Work.Left-info.Monitor.Left,info.Work.Top-info.Monitor.Top);
                    mmi.MaxSize=new Point(info.Work.Right-info.Work.Left,info.Work.Bottom-info.Work.Top);
                    mmi.MinTrack=new Point(MinimumSize.Width,MinimumSize.Height);
                    Marshal.StructureToPtr(mmi,m.LParam,true);
                }
                return;
            }
            base.WndProc(ref m);
            if(m.Msg==WM_NCHITTEST && (int)m.Result==1 && WindowState==FormWindowState.Normal) {
                // The edge left around the content resizes the window.
                var p=PointToClient(new Point((short)((long)m.LParam & 0xffff),(short)(((long)m.LParam>>16) & 0xffff)));
                int e=Edge+2;
                bool left=p.X<e, right=p.X>=ClientSize.Width-e, top=p.Y<e, bottom=p.Y>=ClientSize.Height-e;
                if(top&&left) m.Result=(IntPtr)13; else if(top&&right) m.Result=(IntPtr)14;
                else if(bottom&&left) m.Result=(IntPtr)16; else if(bottom&&right) m.Result=(IntPtr)17;
                else if(left) m.Result=(IntPtr)10; else if(right) m.Result=(IntPtr)11;
                else if(top) m.Result=(IntPtr)12; else if(bottom) m.Result=(IntPtr)15;
            }
        }

        bool Running { get { return child!=null && !child.HasExited; } }
        static Label Label(string text,float size,bool bold=false,Color? color=null) {
            return new Label { Text=text, Font=Theme.Font(size,bold), ForeColor=color ?? Theme.Text, AutoEllipsis=true };
        }
        static PillButton Action(string name,Action action,bool accent=false) {
            var button=new PillButton { Text=name, Accent=accent, AutoSize=true, MinimumSize=new Size(108,36),
                FlatStyle=FlatStyle.Flat, Cursor=Cursors.Hand, ForeColor=Theme.Text,
                Font=Theme.Font(8.75f,true), UseVisualStyleBackColor=false };
            button.FlatAppearance.BorderSize=0;
            button.Click+=(sender,args)=>action();
            return button;
        }
        static TextBox Input(string value,bool multiline=false) {
            return new TextBox { Text=value ?? "", BackColor=Theme.Input, ForeColor=Theme.Text,
                BorderStyle=BorderStyle.FixedSingle, Multiline=multiline };
        }
        static FlowLayoutPanel Buttons(params Control[] children) {
            var panel=new FlowLayoutPanel { Dock=DockStyle.Fill, WrapContents=false, Padding=new Padding(0,4,0,0) };
            panel.Controls.AddRange(children);
            return panel;
        }
        static TableLayoutPanel Rows() {
            var table=new TableLayoutPanel { Dock=DockStyle.Top, AutoSize=true, BackColor=Theme.Card, ColumnCount=3, Padding=new Padding(16,8,16,8) };
            table.CellPaint+=(sender,args)=> {
                if(args.Row<table.RowCount-1) using(var pen=new Pen(Theme.Line))
                    args.Graphics.DrawLine(pen,args.CellBounds.Left,args.CellBounds.Bottom-1,args.CellBounds.Right,args.CellBounds.Bottom-1);
            };
            return table;
        }
        static void Row(TableLayoutPanel table,string label,Control input,Control action=null) {
            int row=table.RowCount++;
            table.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            var caption=Label(label,8.25f,true); caption.Dock=DockStyle.Fill; caption.TextAlign=ContentAlignment.MiddleLeft;
            caption.Margin=new Padding(0,0,10,0); caption.MinimumSize=new Size(145,46);
            var tb=input as TextBox;
            if(tb!=null || input is NumericUpDown) {
                var minimum=input.MinimumSize.Height;
                if(tb!=null) tb.BorderStyle=BorderStyle.None; else ((NumericUpDown)input).BorderStyle=BorderStyle.None;
                input=new InputFrame(input);
                if(minimum>0) input.MinimumSize=new Size(0,minimum+10);
            }
            input.Dock=DockStyle.Fill; input.Margin=new Padding(0,7,9,5);
            table.Controls.Add(caption,0,row); table.Controls.Add(input,1,row);
            if(action!=null) { if(action is FlowLayoutPanel) action.AutoSize=true; table.Controls.Add(action,2,row); }
        }
        static void Columns(TableLayoutPanel table) {
            table.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute,204));
            table.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,100));
            table.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        }
        void Apply(Action action) {
            try { message.Text=""; action(); UpdateStatus(); }
            catch(Exception error) { message.Text=error.Message; }
        }
        void Save() { install.Save(profile); UpdateStatus(); }
        void ShowPage(string name) {
            page=name; status=null; statusReason=null; consoleValue=null; pacingValue=null; resolutionValue=null; renderingValue=null; play=null; logView=null;
            foreach(var item in nav) {
                item.Value.Selected=item.Key==name;
                item.Value.Invalidate();
            }
            main.SuspendLayout();
            while(main.Controls.Count>0) main.Controls[0].Dispose();
            main.Padding=name=="Play"?Padding.Empty:new Padding(28,22,28,18);
            Control body;
            switch(name) {
                case "Settings": body=Settings(); break;
                case "Setup": body=Setup(); break;
                case "Files": body=Files(); break;
                case "Activity": body=Activity(); break;
                case "Updates": body=Updates(); break;
                case "Mods": body=new Panel(); Mods.Refresh(false); break;
                default: body=webBackend ? new Panel() : PlayPage(); break;
            }
            body.Dock=DockStyle.Fill; Theme.DarkScrollBars(body); main.Controls.Add(body); main.ResumeLayout();
            UpdateStatus();
        }
        Control Page(string title,string description,Control body) {
            var layout=new TableLayoutPanel { Dock=DockStyle.Fill, ColumnCount=1, RowCount=3, Margin=Padding.Empty, BackColor=Color.Transparent };
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute,48));
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute,38));
            layout.RowStyles.Add(new RowStyle(SizeType.Percent,100));
            var heading=Label(title,27,true); heading.Font=Theme.Font(19,true); heading.Dock=DockStyle.Fill;
            var sub=Label(description,8f,false,Theme.Muted); sub.Dock=DockStyle.Fill;
            body.Dock=DockStyle.Fill;
            layout.Controls.Add(heading,0,0); layout.Controls.Add(sub,0,1); layout.Controls.Add(body,0,2);
            return layout;
        }
        CheckBox RayTracing() {
            var box=new DarkCheck { Text=profile.RayTracing?"Enabled":"Disabled", AccessibleName="Ray tracing", Checked=profile.RayTracing, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            box.CheckedChanged+=(s,e)=>Apply(()=>{ box.Text=box.Checked?"Enabled":"Disabled"; profile.RayTracing=box.Checked; Save(); });
            return box;
        }
        CheckBox RayReconstruction() {
            var box=new DarkCheck { Text=profile.RayReconstruction?"Enabled":"Disabled", AccessibleName="DLSS Ray Reconstruction", Checked=profile.RayReconstruction, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            box.CheckedChanged+=(s,e)=>Apply(()=>{ box.Text=box.Checked?"Enabled":"Disabled"; profile.RayReconstruction=box.Checked; Save(); });
            // Needs NVIDIA's RR model next to the DLSS one.
            box.Enabled=File.Exists(Path.Combine(install.Full(profile.Dlss),"nvngx_dlssd.dll"));
            return box;
        }
        CheckBox DiagnosticMode() {
            var box=new DarkCheck { Text=profile.DiagnosticMode?"Enabled":"Disabled", AccessibleName="Diagnostic mode: crash data and slow-frame log", Checked=profile.DiagnosticMode, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            box.CheckedChanged+=(s,e)=>Apply(()=>{ box.Text=box.Checked?"Enabled":"Disabled"; profile.DiagnosticMode=box.Checked; Save(); });
            return box;
        }
        CheckBox SmallVramMargin() {
            var box=new DarkCheck { Text=profile.SmallVramMargin?"Enabled":"Disabled", AccessibleName="Use more VRAM: keep a smaller safety margin", Checked=profile.SmallVramMargin, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            box.CheckedChanged+=(s,e)=>Apply(()=>{ box.Text=box.Checked?"Enabled":"Disabled"; profile.SmallVramMargin=box.Checked; Save(); });
            return box;
        }
        CheckBox TexturePressure() {
            var box=new DarkCheck { Text=profile.TexturePressure?"Enabled":"Disabled", AccessibleName="Lower texture detail when VRAM is full", Checked=profile.TexturePressure, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            box.CheckedChanged+=(s,e)=>Apply(()=>{ box.Text=box.Checked?"Enabled":"Disabled"; profile.TexturePressure=box.Checked; Save(); });
            return box;
        }
        ComboBox Choice(string value,IEnumerable<string> options,Action<string> save,bool editable=false) {
            var box=new DarkCombo { DropDownStyle=editable ? ComboBoxStyle.DropDown : ComboBoxStyle.DropDownList,
                BackColor=Theme.Input, ForeColor=Theme.Text, Font=Theme.Font(8.75f), FlatStyle=FlatStyle.Flat, MaxDropDownItems=12 };
            var items=options.ToList();
            if(!items.Contains(value)) items.Add(value);
            box.Items.AddRange(items.Cast<object>().ToArray()); box.SelectedItem=value;
            if(editable) {
                box.Text=value;
                // (Windows selects an editable combo's text when it is made: a bright band on every one.)
                // DarkCombo itself clears the native selection safely after handle creation.
                box.Leave+=(s,e)=>box.SelectionLength=0;
            }
            box.SelectionChangeCommitted+=(s,e)=>Apply(()=>{ value=box.Text.Trim(); save(value); Save(); });
            if(editable) {
                box.Validated+=(s,e)=>Apply(()=>{ if(box.Text.Trim()!=value) { value=box.Text.Trim(); save(value); Save(); } });
                box.KeyDown+=(s,e)=>{ if(e.KeyCode==Keys.Enter) { e.SuppressKeyPress=true; Apply(()=>{ value=box.Text.Trim(); save(value); Save(); }); } };
            }
            return box;
        }
        static string ConsoleName(string value) { return value=="series-s" ? "Xbox Series S" : "Xbox Series X"; }
        ComboBox ConsoleChoice() {
            return Choice(ConsoleName(profile.Console),new[]{"Xbox Series X","Xbox Series S"},
                v=>profile.Console=v=="Xbox Series S" ? "series-s" : "series-x");
        }
        static Label DashboardText(string text,float size,bool mono,Color color) {
            var label=Label(text,size,mono,color);
            if(mono) label.Font=Theme.Mono(size);
            label.BackColor=Color.Transparent;
            return label;
        }
        static void InCard(Control card,Control item,int x,int y,int width,int height) {
            item.Bounds=new Rectangle(x,y,width,height);
            card.Controls.Add(item);
        }
        static DashboardCard Metric(string name,out Label value) {
            var card=new DashboardCard { Dock=DockStyle.Fill, Margin=Padding.Empty };
            string glyph=name=="Console profile"?"Console":name=="Output resolution"?"Monitor":name=="Frame-rate target"?"Pace":"Chip";
            var icon=new LauncherGlyph(glyph) { ForeColor=Theme.Violet };
            var caption=DashboardText(name,6.5f,false,Theme.Muted);
            var metricValue=Label("",8f,true); metricValue.BackColor=Color.Transparent;
            value=metricValue;
            card.Controls.AddRange(new Control[]{icon,caption,metricValue});
            Action arrange=()=> {
                bool showIcon=card.Width>=152;
                icon.Visible=showIcon; icon.Bounds=new Rectangle(12,16,18,18);
                int x=showIcon?40:10;
                caption.Bounds=new Rectangle(x,10,Math.Max(0,card.Width-x-6),18);
                metricValue.Bounds=new Rectangle(x,29,Math.Max(0,card.Width-x-6),24);
            };
            card.Resize+=(s,e)=>arrange(); arrange();
            return card;
        }
        Control PlayPage() {
            var body=new Panel { Dock=DockStyle.Fill, BackColor=Theme.Base };
            var hero=new DashboardCard(palms:true) { Dock=DockStyle.Fill, Margin=Padding.Empty };
            var kicker=Label("Y O U R  N E X T  S E S S I O N",6.5f,true,Color.FromArgb(210,195,246));
            kicker.BackColor=Color.Transparent; kicker.TextAlign=ContentAlignment.MiddleLeft;
            var tag=Label("VICE CITY · LEONIDA",6.25f,true,Theme.Text);
            tag.BackColor=Color.FromArgb(53,46,75); tag.TextAlign=ContentAlignment.MiddleCenter;
            var sub=Label("X I I  /  G A M E  L A U N C H E R",7f,true,Theme.Muted);
            sub.BackColor=Color.Transparent; sub.AccessibleName="XII / GAME LAUNCHER";
            var logo=new Wordmark { AccessibleName="Liveleek" };
            var desc=Label("Configure your experience. Fine-tune your performance.\nGet straight into the game.",8f,false,Theme.Text);
            desc.BackColor=Color.Transparent; desc.AutoEllipsis=false;
            var game=Label("Grand Theft Auto VI",7.5f,true,Theme.Text); game.BackColor=Color.Transparent;
            var gameDot=new LauncherGlyph("Dot") { ForeColor=Theme.Cyan };
            hero.Controls.AddRange(new Control[]{kicker,tag,sub,logo,desc,game,gameDot});
            Action arrangeHero=()=> {
                int x=hero.Width<800?24:36;
                int y=Math.Max(63,hero.Height-203);
                int logoWidth=Math.Min(365,Math.Max(160,hero.Width*52/100));
                kicker.Bounds=new Rectangle(x+30,23,Math.Min(280,Math.Max(0,hero.Width-x-32)),24);
                tag.Visible=hero.Width>570;
                tag.Bounds=new Rectangle(Math.Max(0,hero.Width-148),24,122,25);
                sub.Bounds=new Rectangle(x,y,Math.Max(0,hero.Width-x),23);
                logo.Bounds=new Rectangle(x-2,y+25,logoWidth+4,55);
                desc.Bounds=new Rectangle(x,y+94,Math.Min(390,Math.Max(0,hero.Width-x-10)),52);
                gameDot.Bounds=new Rectangle(x,y+153,9,16);
                game.Bounds=new Rectangle(x+15,y+151,TextRenderer.MeasureText(game.Text,game.Font).Width,23);
            };
            hero.Resize+=(s,e)=>arrangeHero(); arrangeHero();
            hero.Paint+=(s,e)=> {
                int x=hero.Width<800?24:36;
                using(var p=new Pen(Theme.Cyan)) e.Graphics.DrawLine(p,x,35,x+22,35);
                using(var p=new Pen(Theme.Frame)) e.Graphics.DrawLine(p,game.Right+4,game.Top+12,game.Right+32,game.Top+12);
            };

            var launchArea=new Panel { Dock=DockStyle.Bottom, Height=182, BackColor=Theme.LaunchSurface };
            var launchButton=Action("Launch game  →",Launch,true);
            launchButton.AutoSize=false; launchButton.MinimumSize=Size.Empty; launchButton.Font=Theme.Font(10.5f,true);
            launchButton.LaunchPresentation=true; launchButton.GlyphName="Play"; play=launchButton;
            var settings=Action("Launch settings",()=>ShowPage("Settings"));
            settings.AutoSize=false; settings.MinimumSize=Size.Empty; settings.GlyphName="Settings"; settings.IconOnly=true;
            settings.AccessibleName="Launch settings";
            status=Label("",8.5f,true); status.BackColor=Color.Transparent;
            status.TextAlign=ContentAlignment.MiddleLeft;
            statusReason=Label("",7f,false,Theme.Muted); statusReason.BackColor=Color.Transparent;
            statusReason.TextAlign=ContentAlignment.MiddleLeft; statusReason.Cursor=Cursors.Hand;
            var liveStatus=status; var liveReason=statusReason;
            liveReason.Click+=(s,e)=>{ var tab=FixingTab(liveReason.Text); if(tab!=null) ShowPage(tab); };
            var dot=new LauncherGlyph("Dot") { ForeColor=Theme.Cyan };
            liveStatus.ForeColorChanged+=(s,e)=> { if(!dot.IsDisposed) { dot.ForeColor=liveStatus.ForeColor==Theme.Text?Theme.Cyan:liveStatus.ForeColor; dot.Invalidate(); } };
            var profileLabel=Label("CONSOLE PROFILE",6.75f,true,Theme.Muted);
            var profileChoice=ConsoleChoice();
            profileChoice.AccessibleName="Console profile"; profileChoice.Font=Theme.Font(8f);
            var metrics=new TableLayoutPanel { ColumnCount=4, RowCount=1, BackColor=Color.Transparent, Margin=Padding.Empty, Padding=Padding.Empty };
            for(int i=0;i<4;i++) metrics.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,25));
            metrics.RowStyles.Add(new RowStyle(SizeType.Percent,100));
            var cards=new[]{Metric("Console profile",out consoleValue),Metric("Output resolution",out resolutionValue),
                Metric("Frame-rate target",out pacingValue),Metric("Upscaler / FG",out renderingValue)};
            for(int i=0;i<cards.Length;i++) {
                cards[i].Margin=new Padding(i==0?0:5,0,i==3?0:5,0); metrics.Controls.Add(cards[i],i,0);
            }
            launchArea.Controls.AddRange(new Control[]{launchButton,settings,dot,status,statusReason,profileLabel,profileChoice,metrics});
            Action arrangeLaunch=()=> {
                int w=launchArea.Width, pad=w<800?16:28;
                int buttonWidth=w<800?160:218, profileWidth=w<800?139:163;
                int profileX=Math.Max(pad,w-pad-profileWidth);
                launchButton.Bounds=new Rectangle(pad,21,buttonWidth,60);
                settings.Bounds=new Rectangle(launchButton.Right+14,21,44,60);
                int infoX=settings.Right+16;
                dot.Bounds=new Rectangle(infoX,33,9,16);
                liveStatus.Bounds=new Rectangle(infoX+15,29,Math.Max(0,profileX-infoX-25),26);
                liveReason.Bounds=new Rectangle(infoX,55,Math.Max(0,profileX-infoX-10),23);
                profileLabel.Bounds=new Rectangle(profileX,21,profileWidth,20);
                profileChoice.Bounds=new Rectangle(profileX,42,profileWidth,37);
                metrics.Bounds=new Rectangle(pad,99,Math.Max(0,w-pad*2),60);
            };
            launchArea.Resize+=(s,e)=>arrangeLaunch(); arrangeLaunch();
            launchArea.Paint+=(s,e)=> { using(var p=new Pen(Theme.Line)) e.Graphics.DrawLine(p,0,0,launchArea.Width,0); };
            body.Controls.Add(hero); body.Controls.Add(launchArea);
            return body;
        }
        Control Settings() {
            var layout=new TableLayoutPanel { Dock=DockStyle.Fill, ColumnCount=1, RowCount=2 };
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute,53));
            layout.RowStyles.Add(new RowStyle(SizeType.Percent,100));
            var choices=new FlowLayoutPanel { Dock=DockStyle.Fill, WrapContents=false, Padding=new Padding(0,1,0,7) };
            var content=new Panel { Dock=DockStyle.Fill, BackColor=Theme.Base };
            var actions=new Dictionary<string,Func<Control>> {
                {"Launch",LaunchSettings},{"Performance",PerformanceSettings},{"Game",()=>Catalog(false)},{"Advanced",()=>Catalog(true)},{"Controls",ControlsEditor}
            };
            Action<string> select=name=>{
                while(content.Controls.Count>0) content.Controls[0].Dispose();
                var tab=actions[name](); tab.Dock=DockStyle.Fill; content.Controls.Add(tab);
                foreach(PillButton button in choices.Controls) { button.Selected=button.Text==name; button.Invalidate(); }
            };
            foreach(string name in actions.Keys) {
                string selected=name;
                var button=Action(name,()=>select(selected)); button.Navigation=true; button.TabNavigation=true; button.AutoSize=false; button.MinimumSize=Size.Empty;
                button.Font=Theme.Font(8.25f,true); button.Width=name=="Performance"?112:name=="Advanced"?96:87;
                button.Height=36; button.Margin=new Padding(0,0,7,0);
                choices.Controls.Add(button);
            }
            choices.Paint+=(s,e)=> { using(var p=new Pen(Theme.Line)) e.Graphics.DrawLine(p,0,choices.Height-1,choices.Width,choices.Height-1); };
            layout.Controls.Add(choices,0,0); layout.Controls.Add(content,0,1);
            select("Launch");
            return Page("Settings","Launch options, game settings, runtime overrides, and input.",layout);
        }
        static Control Scrolling(Control control) {
            var card=new DashboardCard { Dock=DockStyle.Fill, Padding=new Padding(9) };
            var panel=new Panel { AutoScroll=true, Dock=DockStyle.Fill, BackColor=Color.Transparent };
            panel.Controls.Add(control); card.Controls.Add(panel); return card;
        }
        Control PerformanceSettings() {
            var rows=Rows(); Columns(rows);
            Row(rows,"Pipeline warmup",Choice(profile.Warmup,
                new[]{"Selective","Report only","Full warmup"},v=>profile.Warmup=v));
            Row(rows,"Texture eviction",Choice(profile.MipEviction,
                new[]{"Report only","Title-guided","Title-guided + report","Least recently used"},v=>profile.MipEviction=v));
            Row(rows,"Diagnostic mode",DiagnosticMode());
            var description=Label("Selective warmup learns from past draws. Report-only eviction compares policies in the session log. Diagnostic mode records where the GPU stopped if it hangs and logs every slow frame; it costs a few percent, so leave it off for play.",10,false,Theme.Muted);
            description.MaximumSize=new Size(510,0); description.AutoSize=true;
            Row(rows,"How it works",description);
            return Scrolling(rows);
        }
        Control LaunchSettings() {
            var t=Rows(); Columns(t);
            Row(t,"Console profile",ConsoleChoice());
            Row(t,"Ray tracing",RayTracing());
            Row(t,"Lower texture detail when VRAM is full",TexturePressure());
            Row(t,"Use more VRAM (small safety margin)",SmallVramMargin());
            Row(t,"Output resolution",Choice(profile.Resolution,new[]{"Profile default","1920x1080","2560x1440","2560x1080","3440x1440","3840x2160","5120x1440"},v=>profile.Resolution=v,true));
            Row(t,"Window mode",Choice(profile.Display,new[]{"borderless","windowed"},v=>profile.Display=v));
            Row(t,"Display",Choice(profile.Monitor,new[]{"Primary"}.Concat(Screen.AllScreens.Select(x=>x.DeviceName)),v=>profile.Monitor=v));
            Row(t,"Host pacing (Hz)",Choice(profile.Refresh,new[]{"Automatic","60","75","90","100","120","144","155","160","165","170","175","180","200","240","280","300","360","480","500"},v=>profile.Refresh=v,true),Action("Windows display",()=>Apply(()=>Process.Start(new ProcessStartInfo("ms-settings:display-advanced") { UseShellExecute=true }))));
            Row(t,"Title frame cap",Choice(profile.TitleCap,new[]{"Title default","30","60"},v=>profile.TitleCap=v));
            var graphics=Rows(); Columns(graphics);
            Row(graphics,"Upscaler",Choice(profile.Upscaler,new[]{"off","dlss","fsr","dittosr"},v=>profile.Upscaler=v));
            Row(graphics,"Upscaling quality",Choice(profile.Quality,new[]{"native","ultra quality","quality","balanced","performance","ultra performance"},v=>profile.Quality=v));
            var preset=Choice(profile.DlssPreset ?? "M",new[]{"M","L","K","J"},v=>profile.DlssPreset=v);
            preset.AccessibleName="DLSS model preset";
            preset.Enabled=File.Exists(Path.Combine(install.Full(profile.Dlss),"nvngx_dlss.dll"));
            Row(graphics,"DLSS model preset",preset);
            Row(graphics,"DLSS Ray Reconstruction",RayReconstruction());
            Row(graphics,"Frame generation",Choice(profile.FrameGen,new[]{"off","2x","3x","4x"},v=>profile.FrameGen=v));
            Row(graphics,"Frame-rate limit (fps)",Choice(profile.MaxFps ?? "Off",new[]{"Off","60","90","120","144","165","180","200","240"},v=>profile.MaxFps=v));
            Row(graphics,"Frame generator",Choice(profile.Generator,new[]{"dlss","fsr","mvfg","ditto"},v=>profile.Generator=v));
            Row(graphics,"Stream budget (MiB)",Choice(profile.StreamBudget,new[]{"Profile default","Automatic","2000","2500","3000","4096"},v=>profile.StreamBudget=v,true));
            Row(graphics,"GPU budget (MiB)",Choice(profile.CardBudget,new[]{"Automatic","6144","8192","10240","12288"},v=>profile.CardBudget=v,true));
            var scroll=new Panel { AutoScroll=true, Dock=DockStyle.Fill, BackColor=Theme.Base };
            var groups=new TableLayoutPanel { ColumnCount=1, Dock=DockStyle.Top, AutoSize=true, AutoSizeMode=AutoSizeMode.GrowAndShrink };
            groups.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,100));
            foreach(var rows in new[]{t,graphics}) {
                var group=new DashboardCard { Dock=DockStyle.Top, AutoSize=true, AutoSizeMode=AutoSizeMode.GrowAndShrink,
                    Padding=new Padding(1), Margin=new Padding(0,0,0,14) };
                group.Controls.Add(rows);
                groups.Controls.Add(group,0,groups.RowCount++);
            }
            scroll.Controls.Add(groups);
            return scroll;
        }
    }
}
