using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Drawing;
using System.Linq;
using System.Threading;
using System.Windows.Forms;

namespace Liveleek {
    /// The bar over every page of the classic window: why the full launcher is not open, and the
    /// buttons that set it up and open it. With --legacy-ui and nothing wrong it is one quiet line.
    internal sealed class FallbackBar : Panel {
        internal readonly Label Title, Detail;
        internal readonly PillButton First, Second, Third;
        readonly bool quiet;
        int percent=-2;   // -2: no progress line, -1: at work, how far is not known
        int sweep; readonly System.Windows.Forms.Timer moving=new System.Windows.Forms.Timer { Interval=60 };
        Action first, second, third;
        bool arranging;

        internal FallbackBar(bool quiet) {
            this.quiet=quiet; Dock=DockStyle.Top; DoubleBuffered=true; ResizeRedraw=true; BackColor=quiet ? Theme.Side : Theme.Card;
            AccessibleRole=AccessibleRole.Grouping; AccessibleName="Full launcher";
            Title=new Label { UseMnemonic=false, BackColor=Color.Transparent, ForeColor=quiet ? Theme.Muted : Theme.Text, Font=Theme.Font(quiet ? 7.5f : 9.5f,!quiet) };
            Detail=new Label { UseMnemonic=false, BackColor=Color.Transparent, ForeColor=Theme.Muted, Font=Theme.Font(8f) };
            PillButton Make(int n) {
                var b=new PillButton { FlatStyle=FlatStyle.Flat, Cursor=Cursors.Hand, ForeColor=Theme.Text, Font=Theme.Font(8.25f,true), UseVisualStyleBackColor=false, Visible=false, TabIndex=n };
                b.FlatAppearance.BorderSize=0; return b;
            }
            First=Make(0); Second=Make(1); Third=Make(2);
            First.Click+=(s,e)=>first?.Invoke(); Second.Click+=(s,e)=>second?.Invoke(); Third.Click+=(s,e)=>third?.Invoke();
            foreach(var c in new Control[]{ Title, Detail, First, Second, Third }) c.FontChanged+=(s,e)=>Arrange();
            Controls.AddRange(new Control[]{ Title, Detail, First, Second, Third });
            moving.Tick+=(s,e)=>{ sweep=(sweep+3)%140; Invalidate(new Rectangle(0,Height-Line,Width,Line)); };
            Disposed+=(s,e)=>moving.Dispose();
        }
        /// Pictures and tests only.
        internal int TestDpi;
        int Px(int at96) { return (int)Math.Round(at96*(TestDpi>0 ? TestDpi : DeviceDpi)/96.0); }
        int Line { get { return Px(3); } }

        internal void Say(string title,string detail,params (string Text,bool Accent,Action Do)[] buttons) {
            bool had=First.Focused || Second.Focused || Third.Focused;
            Title.Text=title; Detail.Text=detail ?? "";
            var all=new[]{ First, Second, Third };
            for(int i=0;i<3;i++) {
                bool on=i<buttons.Length;
                if(on) { all[i].Text=buttons[i].Text; all[i].AccessibleName=buttons[i].Text; all[i].Accent=buttons[i].Accent; }
                all[i].Visible=on; all[i].Invalidate();
            }
            first=buttons.Length>0 ? buttons[0].Do : null; second=buttons.Length>1 ? buttons[1].Do : null; third=buttons.Length>2 ? buttons[2].Do : null;
            Arrange();
            // The button that was pressed may be the one that went: the keyboard stays on the bar.
            if(had && buttons.Length>0) First.Focus();
            if(IsHandleCreated) AccessibilityNotifyClients(AccessibleEvents.NameChange,-1);
        }
        internal void Progress(int value) {
            percent=value; moving.Enabled=value==-1; Invalidate();
        }
        protected override void OnSizeChanged(EventArgs e) { base.OnSizeChanged(e); Arrange(); }
        protected override void OnLayout(LayoutEventArgs e) { base.OnLayout(e); Arrange(); }
        protected override void OnDpiChangedAfterParent(EventArgs e) { base.OnDpiChangedAfterParent(e); Arrange(); }
        protected override void OnParentChanged(EventArgs e) { base.OnParentChanged(e); Arrange(); }

        static Size Measure(string text,Font font,int width) {
            return TextRenderer.MeasureText(text.Length==0 ? " " : text,font,new Size(Math.Max(1,width),Int32.MaxValue),TextFormatFlags.WordBreak|TextFormatFlags.NoPrefix);
        }
        /// Text on the left and buttons on the right where there is room, else the buttons below. The
        /// height follows the text, so nothing is cut off whatever the scaling.
        void Arrange() {
            if(arranging || Width<Px(80) || Title==null || Third==null) return;
            arranging=true;
            try {
                int pad=Px(quiet ? 16 : 20), gap=Px(8), top=Px(quiet ? 5 : 11), height=Px(quiet ? 26 : 34), room=Width-2*pad;
                var shown=new List<PillButton>(); foreach(var b in new[]{ First, Second, Third }) if(b.Text.Length>0 && Used(b)) shown.Add(b);
                var widths=shown.Select(b=>TextRenderer.MeasureText(b.Text,b.Font).Width+Px(quiet ? 22 : 30)).ToList();
                int buttons=widths.Sum()+gap*Math.Max(0,shown.Count-1);
                bool beside=quiet || room-buttons-Px(20)>=Px(380);
                int text=beside ? room-buttons-Px(20) : room;
                int titleHeight=Measure(Title.Text,Title.Font,text).Height, detailHeight=Detail.Text.Length==0 ? 0 : Measure(Detail.Text,Detail.Font,text).Height+Px(3);
                int block=titleHeight+detailHeight;
                int inner=beside ? Math.Max(block,height) : block+Px(8)+height;
                Title.SetBounds(pad,beside ? top+(inner-block)/2 : top,text,titleHeight);
                Detail.Visible=detailHeight>0; Detail.SetBounds(pad,Title.Bottom+Px(3),text,Math.Max(0,detailHeight-Px(3)));
                int x=beside ? Width-pad-buttons : pad, y=beside ? top+(inner-height)/2 : top+block+Px(8);
                for(int i=0;i<shown.Count;i++) { shown[i].SetBounds(x,y,widths[i],height); x+=widths[i]+gap; }
                Height=top+inner+top+Line;
            } finally { arranging=false; }
        }
        bool Used(PillButton b) { return b==First ? first!=null : b==Second ? second!=null : third!=null; }
        protected override void OnPaint(PaintEventArgs e) {
            base.OnPaint(e);
            using(var pen=new Pen(Theme.Line)) e.Graphics.DrawLine(pen,0,Height-1,Width,Height-1);
            if(quiet) return;
            if(percent==-2) { using(var mark=new SolidBrush(Theme.Violet)) e.Graphics.FillRectangle(mark,0,0,Px(3),Height); return; }
            using(var fill=new SolidBrush(Theme.Cyan)) {
                if(percent>=0) e.Graphics.FillRectangle(fill,0,Height-Line,Width*percent/100,Line);
                else e.Graphics.FillRectangle(fill,Width*(sweep-40)/100,Height-Line,Width*40/100,Line);
            }
        }
    }

    internal sealed partial class Launcher {
        internal FallbackBar Fallback;
        FullState fullState; SetupTools fullTools; FullSetup fullSetup;
        CancellationTokenSource fullStop; bool fullOpened;
        /// Shows the bar as it is now once more, with why a press was refused.
        Action<string> fullSay;

        /// `state` is why the full launcher is not open, or Fine when the classic window was asked for.
        internal void ShowFallback(FullState state,SetupTools tools) {
            fullState=state; fullTools=tools; fullSetup=new FullSetup(tools);
            Fallback=new FallbackBar(state.Fine);
            main.Parent.Controls.Add(Fallback);   // last, so that it is docked first: over every page
            FormClosed+=(s,e)=>fullStop?.Cancel();
            FullNeeded();
        }
        internal const string SetUpFull="Set up the full launcher", OpenFull="Open the full launcher", TryFull="Try the full launcher again", SetUpAgain="Try again", OpenDownload="Open Microsoft's download page", Repair="Repair it in Windows' settings";
        const string InstalledApps="ms-settings:appsfeatures";
        /// The bar as it stands before anything was pressed. `note` is added when a press was refused.
        void FullNeeded(string note=null) {
            Fallback.Progress(-2); fullSay=FullNeeded;
            string more=note==null ? "" : " "+note;
            switch(fullState.Kind) {
                case FullKind.Fine:
                    Fallback.Say(note ?? "This is the classic window.",null,(OpenFull,false,FullOpen)); break;
                case FullKind.Missing:
                    Fallback.Say("The full launcher needs Microsoft Edge WebView2, which this PC does not have.",
                        "You can play from this classic window meanwhile. The button gets WebView2 from Microsoft and installs it. That needs the internet and can take a few minutes."+more,(SetUpFull,true,FullSetUp)); break;
                case FullKind.Broken:
                    Fallback.Say("The full launcher needs Microsoft Edge WebView2, which does not work here.",
                        "You can play from this classic window meanwhile. The button gets WebView2 from Microsoft and installs it again. That needs the internet and can take a few minutes."+
                        (String.IsNullOrEmpty(Environment.GetEnvironmentVariable("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER")) ? "" : " The Windows variable WEBVIEW2_BROWSER_EXECUTABLE_FOLDER is set and may be the cause.")+more,(SetUpFull,true,FullSetUp)); break;
                case FullKind.Stopped:
                    Fallback.Say("The full launcher did not start, although Microsoft Edge WebView2 is on this PC.",
                        "You can play from this classic window. Trying again uses a fresh folder for the window's data. If that does not help, set WebView2 up again."+more,(TryFull,true,FullOpen),(SetUpFull,false,FullSetUp)); break;
                case FullKind.Files:
                    Fallback.Say("A file of the full launcher could not be loaded.",
                        "You can play from this classic window. A virus scanner may have removed the file; opening the full launcher puts it back. If it happens again, install the newest Liveleek."+more,(TryFull,true,FullOpen)); break;
                case FullKind.Folder:
                    Fallback.Say("The full launcher has no folder it can write its window's data to.",
                        "You can play from this classic window. Free some space, or allow writing to "+FullSetup.OwnFolder+", and try again."+more,(TryFull,true,FullOpen)); break;
            }
        }
        internal async void FullSetUp() {
            if(fullStop!=null) return;
            using(var stop=fullStop=new CancellationTokenSource()) {
                SetupResult result;
                try {
                    // Drawn once for each step: the button is not made anew at every percent.
                    string shown=null; string started=FullTitle;
                    result=await fullSetup.Run((value,line)=>{
                        if(IsDisposed || Fallback.IsDisposed) return;
                        Fallback.Progress(value);
                        if(line==shown) return;
                        shown=line;
                        Fallback.Say(started,line,(fullSetup.Installing ? "Stop waiting" : "Cancel",false,()=>stop.Cancel()));
                    },stop.Token);
                } finally { fullStop=null; }
                if(IsDisposed || Fallback.IsDisposed) return;
                Fallback.Progress(-2);
                if(result.End==SetupEnd.Ready) FullReady(result.Text);
                else FullFailed(result);
            }
        }
        const string FullTitle="Setting up the full launcher";
        void FullReady(string note) {
            fullSay=FullReady;
            // It was there before as well: whether it works now, only trying can tell.
            if(fullState.Kind==FullKind.Stopped) {
                Fallback.Say("Microsoft Edge WebView2 is there. Try the full launcher again.",(note.Length>0 ? note+" " : "")+"Trying it closes this classic window. If it does not help, "+RepairHow,(TryFull,true,FullOpen),(Repair,false,()=>FullPage(InstalledApps,FullReady)));
                return;
            }
            Fallback.Say("The full launcher is ready.",(note.Length>0 ? note+" " : "")+"Opening it closes this classic window.",(OpenFull,true,FullOpen));
        }
        const string RepairHow="repair it in Windows' settings: Microsoft Edge WebView2 Runtime, Modify, Repair.";
        void FullFailed(SetupResult result) {
            fullSay=no=>FullFailed(new SetupResult(SetupEnd.Failed,no,result.Ran));
            var again=(SetUpAgain,true,(Action)FullSetUp); var page=(OpenDownload,false,(Action)(()=>FullPage(FullSetup.Page,fullSay)));
            string title=result.End==SetupEnd.Cancelled ? "The full launcher was not set up." : "The full launcher could not be set up.";
            // Microsoft's program may take a WebView2 that is registered for a good one, whatever is left of
            // it. Then Windows' own repair is the way; some PCs do not list it there, so the page as well.
            if(result.Ran && fullState.Kind==FullKind.Broken) {
                Fallback.Say(title,result.Text+" Instead, "+RepairHow+" If it is not listed, get the Evergreen Standalone Installer from Microsoft's page. Then start Liveleek again.",
                    (Repair,true,()=>FullPage(InstalledApps,fullSay)),(SetUpAgain,false,FullSetUp),page);
                return;
            }
            string detail=result.Text+" You can also install WebView2 from Microsoft's page, then start Liveleek again. Playing from this window works as before.";
            if(fullState.Kind==FullKind.Stopped) Fallback.Say(title,detail,again,page,(TryFull,false,FullOpen));
            else Fallback.Say(title,detail,again,page);
        }
        void FullPage(string address,Action<string> say) {
            try { fullTools.OpenPage(address); }
            catch(Win32Exception) { say(address==InstalledApps ? "Windows' settings could not be opened from here." : "The browser could not be opened. The address is "+address+"."); }
        }
        /// Why the full launcher cannot be opened just now, or null.
        internal string FullRefused() {
            if(Running || benchmark!=null || Install.RuntimeProcesses.Any(fullTools.Runs)) return "Close the game first, then press the button again.";
            if(fullTools.Runs("Liveleek.Update")) return "An update of Liveleek is running. Wait until it is done, then press the button again.";
            if(Mods.Busy) return "A mod is being installed. Wait until it is done, then press the button again.";
            if(fullStop!=null) return "The setup is still running.";
            if(Unsaved(main)) return "This page holds text that is not saved. Save it or go to another page, then press the button again.";
            return null;
        }
        internal void FullOpen() {
            if(fullOpened) return;
            string no=FullRefused();
            if(no==null) {
                try {
                    // What failed with one folder for the window's data is tried with the other.
                    if(fullState.Kind==FullKind.Stopped) { var saved=UiState.Load(install); saved.OwnWebFolder=!saved.OwnWebFolder; saved.Save(install); }
                    fullTools.OpenLauncher(FullSetup.OpenArguments());
                    fullOpened=true;
                } catch(Exception e) when(e is Win32Exception || e is InvalidOperationException || e is System.IO.IOException) { no="Windows could not start it: "+e.Message; }
            }
            if(fullOpened) { Close(); return; }
            fullTools.Log("opening the full launcher refused: "+no);
            fullSay(no);
        }

        /// The bar in each of its states, for pictures (--preview) and tests. Nothing is fetched or run.
        internal static readonly string[] FallbackViews={ "missing","broken","stopped","files","folder","quiet","quiet-refused","download","install","ready","ready-refused","ready-stopped","failed","failed-stopped","failed-broken","cancelled" };
        internal void ShowFallbackView(string view) {
            var kind=view=="broken" || view=="failed-broken" ? FullKind.Broken : view=="stopped" || view=="failed-stopped" || view=="ready-stopped" ? FullKind.Stopped : view=="files" ? FullKind.Files : view=="folder" ? FullKind.Folder : view.StartsWith("quiet") ? FullKind.Fine : FullKind.Missing;
            const string busy="Close the game first, then press the button again.";
            ShowFallback(new FullState { Kind=kind },new SetupTools { OpenPage=_=>{ }, OpenLauncher=_=>{ }, Start=(f,a)=>null });
            switch(view) {
                case "quiet-refused": FullNeeded(busy); break;
                case "download": Fallback.Progress(62); Fallback.Say(FullTitle,"Downloading Microsoft's WebView2 setup…",("Cancel",false,()=>{ })); break;
                case "install": Fallback.Progress(70); Fallback.Say(FullTitle,"Microsoft's setup is downloading and installing WebView2. This can take a few minutes…",("Stop waiting",false,()=>{ })); break;
                case "ready": FullReady(""); break;
                case "ready-stopped": FullReady("Microsoft's setup ended with code 0x80040828, but WebView2 is there."); break;
                case "failed-broken": FullFailed(new SetupResult(SetupEnd.Failed,FullSetup.Explain(unchecked((int)0x80040828)),true)); break;
                case "ready-refused": FullReady(busy); break;
                case "failed": case "failed-stopped": FullFailed(new SetupResult(SetupEnd.Failed,"Microsoft could not be reached. This PC seems to be offline, or a firewall blocks it.")); break;
                case "cancelled": FullFailed(new SetupResult(SetupEnd.Cancelled,"Cancelled. Nothing was installed.")); break;
            }
        }
    }
}
