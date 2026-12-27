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
        readonly Label message = new MessageLine();
        readonly Dictionary<string,PillButton> nav = new Dictionary<string,PillButton>();
        readonly Timer timer = new Timer { Interval=500 };
        Process child;
        string logFile, targetScreen, activityText;
        bool positioned, targetBorderless;
        string page = "Play";
        /// The Settings tab last shown, so coming back to Settings opens it again.
        string settingsTab;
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
                DarkCombo.Headless=true;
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
                int imageHeight=Px(brand.Height<Px(170)?67:87);
                int y=Px(brand.Height<Px(170)?10:25);
                brandLogo.Bounds=new Rectangle((brand.Width-Px(106))/2,y,Px(106),imageHeight);
                brandName.Bounds=new Rectangle(0,y+imageHeight+Px(1),brand.Width,Px(28));
                brandSub.Bounds=new Rectangle(0,y+imageHeight+Px(29),brand.Width,Px(20));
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
            // The rows keep clear of the scroll bar, which is there only in a low window.
            navigation.ClientSizeChanged+=(s,e)=> {
                int width=Math.Max(60,navigation.ClientSize.Width-navigation.Padding.Horizontal);
                foreach(Control row in navigation.Controls) if(row.Width!=width) row.Width=width;
            };
            sidebar.Resize+=(s,e)=> { brand.Height=Px(sidebar.Height<Px(690)?130:204); };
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
            if(!webBackend) WholeMessage(footer);
            workspace.Controls.Add(main); workspace.Controls.Add(footer);
            Controls.Add(workspace); Controls.Add(sidebar); Controls.Add(header);
            timer.Tick+=Tick; timer.Start();
            FormClosing+=(s,e)=> {
                if(e.CloseReason==CloseReason.UserClosing && Running) {
                    e.Cancel=true; WindowState=FormWindowState.Minimized;
                }
            };
            ScaleWindow();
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
            return new Words { Text=text, Font=Theme.Font(size,bold), ForeColor=color ?? Theme.Text, AutoEllipsis=true, UseMnemonic=false };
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
            // The web window's logic host never shows these: no layout pass for each control added.
            // The classic window: as in Rows.
            panel.SuspendLayout();
            panel.Controls.AddRange(children);
            return panel;
        }
        static TableLayoutPanel Rows() {
            var table=new TableLayoutPanel { Dock=DockStyle.Top, AutoSize=true, BackColor=Theme.Card, ColumnCount=3, Padding=new Padding(16,8,16,8) };
            // Hidden logic host (1.3.58): a table that lays itself out again for every row added
            // took 30 ms a row with buttons in it (Files: 100 ms, measured with --bench).
            // The classic window lays it out once, when the page is complete (Fit).
            table.SuspendLayout();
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
            // A text takes the lines it needs at the width there is.
            if(!DarkCombo.Headless && input is Label words) { words.AutoSize=true; words.MaximumSize=Size.Empty; words.AutoEllipsis=false; words.TextAlign=ContentAlignment.MiddleLeft; }
            input.Dock=DockStyle.Fill; input.Margin=new Padding(0,7,9,5);
            table.Controls.Add(caption,0,row); table.Controls.Add(input,1,row);
            if(action!=null) { if(action is FlowLayoutPanel) action.AutoSize=true; table.Controls.Add(action,2,row); }
        }
        /// One plain sentence under a row's name. The web page shows it (WebBridge.DescribeWeb);
        /// the WinForms window, kept for --legacy-ui, has no room for it. `back`: 0 is the last
        /// row added, -1 the one before it.
        static void Hint(TableLayoutPanel table,string text,int back=0) {
            var caption=table.GetControlFromPosition(0,table.RowCount-1+back);
            if(caption!=null) caption.AccessibleDescription=text;
        }
        static void Columns(TableLayoutPanel table) {
            table.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute,176));
            table.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,100));
            table.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        }
        void Apply(Action action) {
            try { message.Text=""; action(); UpdateStatus(); }
            catch(Exception error) {
                message.Text=error.Message; applyFailed=true;
                // Not now: the row that was changed may be the one that called. The web page: WebDispatch.
                if(install.Reread && !webBackend && IsHandleCreated) BeginInvoke(new Action(ShowReread));
            }
        }
        /// The profile was read anew (Install.Unchanged): the page is drawn again with it, but not over
        /// text that is typed and not saved.
        void ShowReread() {
            install.Reread=false;
            if(AutoUpdate.Found?.Pre==true && !profile.PreReleases) AutoUpdate.Forget();
            if(Unsaved(main)) return;
            string said=message.Text; ShowPage(page); message.Text=said;
        }
        /// The last Apply failed and the web page has not been told yet (WebSnapshot tells it once).
        bool applyFailed;
        void Save() { install.Save(profile); UpdateStatus(); }
        /// Rows whose sentence depends on other rows, written again at every change.
        Action notes;
        void Note(TableLayoutPanel table,Func<string> text) {
            var caption=table.GetControlFromPosition(0,table.RowCount-1);
            notes+=()=>caption.AccessibleDescription=text();
            caption.AccessibleDescription=text();
        }
        void ShowPage(string name) {
            page=name; notes=null; status=null; statusReason=null; consoleValue=null; pacingValue=null; resolutionValue=null; renderingValue=null; play=null; logView=null;
            foreach(var item in nav) {
                item.Value.Selected=item.Key==name;
                item.Value.Invalidate();
            }
            NoLongerSaved();
            main.SuspendLayout();
            while(main.Controls.Count>0) main.Controls[0].Dispose();
            main.Padding=name=="Play"?Padding.Empty:new Padding(Px(28),Px(22),Px(28),Px(18));
            Control body;
            if(name=="Play" || name=="Mods") Mods.Mend();
            switch(name) {
                case "Settings": body=Settings(); break;
                case "Setup": body=Setup(); break;
                case "Files": body=Files(); break;
                case "Activity": body=Activity(); break;
                case "Updates": body=Updates(); break;
                case "Mods": body=webBackend ? new Panel() : ModsPage(); Mods.Refresh(false); break;
                default: body=webBackend ? new Panel() : PlayPage(); break;
            }
            body.Dock=DockStyle.Fill; Theme.DarkScrollBars(body); main.Controls.Add(body); Fit(body); main.ResumeLayout();
            UpdateStatus();
        }
        /// "Saved" is about the page it was said on.
        void NoLongerSaved() { if(!webBackend && message.Text=="Saved") message.Text=""; }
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
        ComboBox Choice(string value,IEnumerable<string> options,Action<string> save,bool editable=false,bool inProfile=true) {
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
            box.SelectionChangeCommitted+=(s,e)=>Apply(()=>{
                // Refused: the choice goes back to what is still in force.
                try { save(box.Text.Trim()); } catch { box.SelectedItem=value; throw; }
                value=box.Text.Trim();
                if(inProfile) Save();
            });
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
        DashboardCard Metric(string name,out Label value) {
            var card=new DashboardCard { Dock=DockStyle.Fill, Margin=Padding.Empty };
            string glyph=name=="Console profile"?"Console":name=="Output resolution"?"Monitor":name=="Frame rate"?"Pace":"Chip";
            var icon=new LauncherGlyph(glyph) { ForeColor=Theme.Violet };
            var caption=DashboardText(name,6.5f,false,Theme.Muted);
            var metricValue=Label("",8f,true); metricValue.BackColor=Color.Transparent;
            value=metricValue;
            card.Controls.AddRange(new Control[]{icon,caption,metricValue});
            Action arrange=()=> {
                bool showIcon=card.Width>=Px(152);
                icon.Visible=showIcon; icon.Bounds=new Rectangle(Px(12),Px(16),Px(18),Px(18));
                int x=Px(showIcon?40:10);
                caption.Bounds=new Rectangle(x,Px(10),Math.Max(0,card.Width-x-Px(6)),Px(18));
                metricValue.Bounds=new Rectangle(x,Px(29),Math.Max(0,card.Width-x-Px(6)),Px(24));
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
            bool gameFits=true;
            Action arrangeHero=()=> {
                int x=Px(hero.Width<Px(800)?24:36);
                int y=Math.Max(Px(63),hero.Height-Px(203));
                int logoWidth=Math.Min(Px(365),Math.Max(Px(160),hero.Width*52/100));
                kicker.Bounds=new Rectangle(x+Px(30),Px(23),Math.Min(Px(280),Math.Max(0,hero.Width-x-Px(32))),Px(24));
                tag.Visible=hero.Width>Px(570);
                tag.Bounds=new Rectangle(Math.Max(0,hero.Width-Px(148)),Px(24),Px(122),Px(25));
                sub.Bounds=new Rectangle(x,y,Math.Max(0,hero.Width-x),Px(23));
                logo.Bounds=new Rectangle(x-2,y+Px(25),logoWidth+4,Px(55));
                desc.Bounds=new Rectangle(x,y+Px(94),Math.Min(Px(390),Math.Max(0,hero.Width-x-Px(10))),Px(52));
                gameDot.Bounds=new Rectangle(x,y+Px(153),Px(9),Px(16));
                game.Bounds=new Rectangle(x+Px(15),y+Px(151),TextRenderer.MeasureText(game.Text,game.Font).Width,Px(23));
                // A tall fallback bar in the smallest window leaves no room for this line: not half of it.
                gameFits=game.Top+Px(18)<=hero.Height; game.Visible=gameDot.Visible=gameFits;
            };
            hero.Resize+=(s,e)=>arrangeHero(); arrangeHero();
            hero.Paint+=(s,e)=> {
                int x=Px(hero.Width<Px(800)?24:36);
                using(var p=new Pen(Theme.Cyan)) e.Graphics.DrawLine(p,x,Px(35),x+Px(22),Px(35));
                if(gameFits) using(var p=new Pen(Theme.Frame)) e.Graphics.DrawLine(p,game.Right+Px(4),game.Top+Px(12),game.Right+Px(32),game.Top+Px(12));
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
            statusReason=new LinkWords { Font=Theme.Font(7f), ForeColor=Theme.Muted }; statusReason.BackColor=Color.Transparent;
            statusReason.TextAlign=ContentAlignment.MiddleLeft;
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
                Metric("Frame rate",out pacingValue),Metric("Upscaler / FG",out renderingValue)};
            for(int i=0;i<cards.Length;i++) {
                cards[i].Margin=new Padding(i==0?0:5,0,i==3?0:5,0); metrics.Controls.Add(cards[i],i,0);
            }
            launchArea.Controls.AddRange(new Control[]{launchButton,settings,dot,status,statusReason,profileLabel,profileChoice,metrics});
            Action arrangeLaunch=()=> {
                int w=launchArea.Width; bool narrow=w<Px(800); int pad=Px(narrow?16:28);
                int buttonWidth=Px(narrow?160:218), profileWidth=Px(narrow?139:163);
                int profileX=Math.Max(pad,w-pad-profileWidth);
                launchButton.Bounds=new Rectangle(pad,Px(21),buttonWidth,Px(60));
                settings.Bounds=new Rectangle(launchButton.Right+Px(14),Px(21),Px(44),Px(60));
                int infoX=settings.Right+Px(16);
                dot.Bounds=new Rectangle(infoX,Px(33),Px(9),Px(16));
                liveStatus.Bounds=new Rectangle(infoX+Px(15),Px(29),Math.Max(0,profileX-infoX-Px(25)),Px(26));
                liveReason.Bounds=new Rectangle(infoX,Px(55),Math.Max(0,profileX-infoX-Px(10)),Px(23));
                profileLabel.Bounds=new Rectangle(profileX,Px(21),profileWidth,Px(20));
                profileChoice.Bounds=new Rectangle(profileX,Px(42),profileWidth,Px(37));
                metrics.Bounds=new Rectangle(pad,Px(99),Math.Max(0,w-pad*2),Px(60));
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
            // 1.3.58: Display is new, and Performance and Controls gained cards: the runtime's
            // plain switches, which were only on Advanced (QuickSettings.cs). In the web window
            // Game and Advanced are drawn by the page itself from the catalog (WebCatalog).
            var actions=new Dictionary<string,Func<Control>> {
                {"Launch",LaunchSettings},{"Display",()=>Cards(QuickCards("Display"))},{"Performance",PerformanceSettings},
                {"Game",()=>webBackend ? new WebCatalog(false) : Catalog(false)},{"Controls",ControlsSettings},
                {"Advanced",()=>webBackend ? new WebCatalog(true) : Catalog(true)}
            };
            Action<string> select=name=>{
                NoLongerSaved();
                while(content.Controls.Count>0) content.Controls[0].Dispose();
                var tab=actions[name](); tab.Dock=DockStyle.Fill; content.Controls.Add(tab); FitNow(tab);
                settingsTab=name;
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
            select(settingsTab!=null && actions.ContainsKey(settingsTab) ? settingsTab : "Launch");
            return Page("Settings","How the game starts, looks, runs and is controlled.",layout);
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
            Hint(rows,"Selective learns from past sessions which shaders to prepare before play.",-1);
            Hint(rows,"Report only compares the policies in the session log and changes nothing.");
            Row(rows,"Diagnostic mode",DiagnosticMode());
            Hint(rows,"Records where the GPU stopped if it hangs, and logs slow frames: the worst of every two seconds, and freezes of 95 ms or more at once. Costs a few percent, so leave it off for play.");
            rows.AccessibleName="Shaders and diagnostics";
            if(!webBackend) {
                var description=Label("Selective warmup learns from past draws. Report-only eviction compares policies in the session log. Diagnostic mode records where the GPU stopped if it hangs and logs slow frames: the worst of every two seconds, and freezes of 95 ms or more at once. It costs a few percent, so leave it off for play.",10,false,Theme.Muted);
                Row(rows,"How it works",description);
            }
            return Cards(new Control[]{rows}.Concat(QuickCards("Performance")));
        }
        const string LimitOff="Off", LimitScreen="Just under the screen's refresh rate";
        static readonly string[] Limits={LimitOff,LimitScreen,"30","60","90","120","144","165","180","200","240"};
        /// The limit in force as its row names it, whichever way the runtime's variable spells it.
        static string LimitName(string set) {
            set=(set ?? "").Trim().ToLowerInvariant();
            return set=="" || set=="off" || set=="0" || set=="none" ? LimitOff : set=="auto" ? LimitScreen : set;
        }
        void SetLimit(string name) {
            // Set for every program in Windows, "Off" has to be said; otherwise it is no entry at all.
            string value=name==LimitScreen ? "auto" : name!=LimitOff ? name : String.IsNullOrWhiteSpace(Environment.GetEnvironmentVariable(Install.LimitKey)) ? null : "off";
            install.RefuseVariable(profile,Install.LimitKey,value);
            if(value==null) profile.Advanced.Remove(Install.LimitKey); else profile.Advanced[Install.LimitKey]=value;
        }
        /// A setting the game keeps in its own settings file, shown beside what belongs to it: the
        /// same entry as its row on the Game tab, with the same reasons for not taking a change.
        void GameRow(TableLayoutPanel rows,string key,string label,string hint) {
            const string standard="Default";
            var field=install.GameFields.FirstOrDefault(f=>f.Key==key);
            if(field==null) return;
            string now=null, why=null;
            try { Install.ReadIni(install.SettingsFile(profile)).TryGetValue(key,out now); } catch(IOException) { } catch(UnauthorizedAccessException) { }
            string set=profile.Advanced.TryGetValue(field.Env,out var own) ? own : Environment.GetEnvironmentVariable(field.Env);
            if(!String.IsNullOrWhiteSpace(set)) { now=set.Trim(); why="Set by "+field.Env+(own!=null ? " on Advanced." : " in Windows."); }
            else if(install.GameExe(profile).Length==0) why="Choose the game folder in Game files first: this is saved in the game's own settings file.";
            else if(Running) why="Close the game before changing this: it saves its own settings when it closes.";
            var box=Choice(String.IsNullOrWhiteSpace(now) || now=="default" ? standard : now,new[]{standard}.Concat(field.Choices.Select(c=>c.Trim())),v=>{
                if(Running) throw new InvalidOperationException("Close the game before changing its saved settings.");
                Install.UpdateIni(install.SettingsFile(profile),new Dictionary<Field,string>{{field,v==standard ? "default" : v}});
                message.Text="Saved";
            },false,false);
            box.AccessibleName=label; box.Enabled=why==null;
            Row(rows,label,box); Hint(rows,why ?? hint);
        }
        Control LaunchSettings() {
            notes=null;
            var t=Rows(); Columns(t);
            t.AccessibleName="Session";
            Row(t,"Console profile",ConsoleChoice());
            Hint(t,"The console the game believes it runs on. Its own output is 2560x1440 as Series X and 1920x1080 as Series S.");
            PlayerNameRow(t);
            Row(t,"Ray tracing",RayTracing());
            Hint(t,"The game's ray-traced effects.");
            var brake=Choice(profile.TextureBrake,new[]{"Automatic","On","Off"},v=>profile.TextureBrake=v);
            brake.AccessibleName="Lower texture detail when VRAM is full";
            Row(t,"Lower texture detail when VRAM is full",brake);
            Hint(t,"Loads the sharpest textures later instead of stuttering when the card's memory is full. Automatic uses it on NVIDIA cards that leave the game less than 16 GB, with a lighter form for those up to 8 GB, and does nothing on other cards.");
            Row(t,"Use more VRAM (small safety margin)",SmallVramMargin());
            Note(t,Install.VramNote);
            Row(t,"Output resolution",Choice(profile.Resolution,new[]{"Profile default","1920x1080","2560x1440","2560x1080","3440x1440","3840x2160","5120x1440"},v=>profile.Resolution=v,true));
            Hint(t,"Profile default follows the console profile. You can type another size.");
            Row(t,"Window mode",Choice(profile.Display,new[]{"borderless","windowed"},v=>profile.Display=v));
            Row(t,"Display",Choice(profile.Monitor,new[]{"Primary"}.Concat(Screen.AllScreens.Select(x=>x.DeviceName)),v=>profile.Monitor=v),Action("Windows display",()=>Apply(()=>Process.Start(new ProcessStartInfo("ms-settings:display-advanced") { UseShellExecute=true }))));
            Hint(t,"The game opens on this screen. Whether HDR is used, and a limit just under the refresh rate, go by it.");
            Row(t,"Title frame cap",Choice(profile.TitleCap,new[]{"Title default","30","40","60"},v=>profile.TitleCap=v));
            Hint(t,"The most frames a second the game itself makes, without generated ones. 40 is even on a 120 Hz screen.");
            var graphics=Rows(); Columns(graphics);
            graphics.AccessibleName="Upscaling and frame generation";
            Row(graphics,"Upscaler",Choice(profile.Upscaler,new[]{"off","dlss","fsr","dittosr"},v=>profile.Upscaler=v));
            Row(graphics,"Upscaling quality",Choice(profile.Quality,new[]{"native","ultra quality","quality","balanced","performance","ultra performance"},v=>profile.Quality=v));
            var preset=Choice(String.IsNullOrWhiteSpace(profile.DlssPreset) ? "M" : profile.DlssPreset,new[]{Install.AutomaticPreset,"J","K","L","M"},v=>profile.DlssPreset=v);
            preset.AccessibleName="DLSS model preset";
            preset.Enabled=File.Exists(Path.Combine(install.Full(profile.Dlss),"nvngx_dlss.dll"));
            Row(graphics,"DLSS model preset",preset);
            Note(graphics,()=>Install.PresetNote(profile));
            Row(graphics,"DLSS Ray Reconstruction",RayReconstruction());
            GameRow(graphics,"upscaler_sharpening","Sharpening","Sharpens the upscaled picture under DLSS and FSR. DittoSR has its own.");
            Row(graphics,"Frame generation",Choice(profile.FrameGen,new[]{"off","2x","3x","4x","5x","6x"},v=>profile.FrameGen=v));
            Note(graphics,()=>"Adds pictures between the game's own frames. DLSS goes as high as your card and driver offer, MVFG up to 6x on any card, FSR and DittoSR 2x."+Install.FactorNote(profile));
            Row(graphics,"Frame generator",Choice(profile.Generator,new[]{"dlss","fsr","mvfg","ditto"},v=>profile.Generator=v));
            var limit=Choice(LimitName(Install.LimitOf(profile)),Limits,SetLimit);
            limit.AccessibleName="Frame-rate limit (fps)";
            Row(graphics,"Frame-rate limit (fps)",limit);
            Note(graphics,()=>"The most pictures shown each second, generated ones included. The limit never holds the game itself under 30: frame generation is lowered at the start for that. If you raise it again in the F10 menu, or move the game to a slower screen, more than the limit is shown."+Install.LimitNote(profile));
            GameRow(graphics,"reflex","NVIDIA Reflex","Starts each frame as late as the card can take it, so your input shows sooner. Boost also holds the card at its highest clock. NVIDIA cards.");
            Row(graphics,"Stream budget (MiB)",Choice(profile.StreamBudget,new[]{"Profile default","Automatic","2000","2500","3000","4096"},v=>profile.StreamBudget=v,true));
            Row(graphics,"GPU budget (MiB)",Choice(profile.CardBudget,new[]{"Automatic","6144","8192","10240","12288"},v=>profile.CardBudget=v,true));
            return Cards(new[]{t,graphics});
        }
        /// The devices card above the controls.ini editor.
        Control ControlsSettings() {
            var layout=new TableLayoutPanel { Dock=DockStyle.Fill, ColumnCount=1, RowCount=2 };
            layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,100));
            // The window without WebView2 shares its height: a fixed 230 px for the card left the
            // editor about five lines at 125% scaling. The card scrolls.
            layout.RowStyles.Add(new RowStyle(webBackend ? SizeType.AutoSize : SizeType.Percent,webBackend ? 0 : 40));
            layout.RowStyles.Add(new RowStyle(SizeType.Percent,webBackend ? 100 : 60));
            layout.Controls.Add(Cards(QuickCards("Controls")),0,0);
            layout.Controls.Add(ControlsEditor(),0,1);
            return layout;
        }
    }
}
