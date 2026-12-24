using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Windows.Forms;

namespace Liveleek {
    // What only the classic window needs: its size on a scaled screen, the Mods page, and the list
    // of the Game and Advanced tabs. The full launcher draws these in its page.
    internal sealed partial class Launcher {
        /// Every number in this window's code is for a screen at 100 %.
        int Px(int at96) { return (int)Math.Round(at96*Theme.Scale(this)); }
        /// Windows scales a font by itself, a size only when the window goes to another screen. Up to
        /// 1.3.57 a window that opened at 125 or 150 % had large letters in rows made for small ones.
        void ScaleWindow() {
            float z=Theme.Scale(this);
            if(Math.Abs(z-1)>.01) Scale(new SizeF(z,z));
            // Never larger than the screen: at 175 % even the smallest size is, on a 1080p one.
            var room=Screen.PrimaryScreen.WorkingArea.Size;
            MinimumSize=new Size(Math.Min(MinimumSize.Width,room.Width),Math.Min(MinimumSize.Height,room.Height));
            Size=new Size(Math.Min(Width,room.Width),Math.Min(Height,room.Height));
        }
        /// A page or a part of one, made for 100 %, at this screen's scaling. Once for each part.
        void Fit(Control made) {
            if(webBackend) return;
            float z=Theme.Scale(this);
            made.SuspendLayout();
            if(Math.Abs(z-1)>.01) made.Scale(new SizeF(z,z));
            Settle(made); made.ResumeLayout(true);
        }
        /// Rows() and Buttons() hold their layout back while they are filled.
        static void Settle(Control at) {
            foreach(Control c in at.Controls) Settle(c);
            if(at is TableLayoutPanel || at is FlowLayoutPanel) at.ResumeLayout(true);
        }
        /// The same for a part made while its page is already there. (Before that, ShowPage does it.)
        void FitNow(Control made) { if(!webBackend && made.FindForm()!=null) Fit(made); }
        protected override void OnDpiChanged(DpiChangedEventArgs e) {
            base.OnDpiChanged(e);
            // Play places its parts itself, and nothing typed is lost there.
            if(!webBackend && page=="Play" && IsHandleCreated) BeginInvoke(new Action(()=>{ if(!IsDisposed && page=="Play") ShowPage("Play"); }));
        }
        /// The line at the bottom says what went wrong and what to do: it gets as many lines as that takes,
        /// up to six. (Two at most until 1.3.57; of a longer message the end, with the help, was cut.)
        void WholeMessage(Panel footer) {
            bool busy=false;
            EventHandler fit=(s,e)=> {
                if(busy || IsDisposed || message.Width<Px(60)) return;
                int need=MessageLine.Need(message);
                int height=Math.Max(Px(33),Math.Min(need,6*message.Font.Height+2)+Px(8));
                if(height!=footer.Height) { busy=true; footer.Height=height; busy=false; }
            };
            message.TextChanged+=fit; Shown+=fit;
            // After the layout that changed it: in the middle of that, the new height is lost.
            message.SizeChanged+=(s,e)=>{ if(IsHandleCreated && !busy) BeginInvoke(new Action(()=>fit(s,e))); };
        }

        // ---- Mods ----------------------------------------------------------------------------------

        const string ModsElsewhere="The full launcher finds, installs and updates mods. This window turns the installed ones on and off.";
        /// How a control is found again after its part of the page was drawn anew.
        static string Called(Control c) { return c==null ? null : c.AccessibleName ?? (c is ButtonBase ? c.Text : null); }
        static Control Named(Control at,string name) {
            if(name==null) return null;
            foreach(Control c in at.Controls) { if(c.CanSelect && Called(c)==name) return c; var inner=Named(c,name); if(inner!=null) return inner; }
            return null;
        }
        /// The installed mods, drawn from ModManager.View() and changed through WebMods, like the full
        /// launcher's page: the same rules and the same messages. While the page is there only what
        /// changed is changed: a switch that was used stays where it is, under the pointer and with the
        /// keyboard. So nothing is disabled while work goes on; what is asked then is refused in words.
        Control ModsPage() {
            var holder=new Panel { BackColor=Theme.Base };
            ScrollableControl body=null; Control top=null, list=null; string topShown=null, listShown=null;
            var switches=new List<DarkCheck>(); bool setting=false, worked=false, gone=false; int said=-1, busyFor=0;
            string progress=null, asked=null; bool askedOn=false; var lacked=new List<string>();
            Action draw=null;
            Action<object,string,bool> askFor=(request,name,on)=> {
                if(setting) return;
                bool taken=false; Apply(()=>{ WebMods(JsonSerializer.SerializeToElement(request)); taken=true; });
                if(taken) { asked=name; askedOn=on; } else topShown=null;   // refused: what was chosen goes back
                // Not now: the control that was used can be one of those that go.
                if(IsHandleCreated) BeginInvoke(new Action(draw)); else draw();
            };
            Action<object> ask=request=>askFor(request,null,false);
            // Puts `made` in the place of `old`; the keyboard stays on the control of the same name.
            Action<Control,Control> swap=(old,made)=> {
                var card=old.Parent; bool here=ActiveControl!=null && old.Contains(ActiveControl); string name=here ? Called(ActiveControl) : null;
                card.SuspendLayout(); card.Controls.Add(made); FitNow(made);
                if(here) ActiveControl=Named(made,name) ?? Named(made,"Use mods") ?? switches.FirstOrDefault() ?? Named(top,"Use mods");
                old.Dispose(); card.ResumeLayout(true);
            };
            // What is said once the work is done. Only when the page is left does it come later.
            Action<JsonElement,bool,List<string>> tell=(view,busy,lacks)=> {
                var job=view.GetProperty("job"); var say=view.GetProperty("say"); int number=say.ValueKind==JsonValueKind.Object ? say.GetProperty("number").GetInt32() : 0;
                if(said<0) said=number;   // what was said before the page opened is not news
                if(busy) { int percent=job.GetProperty("percent").GetInt32(); if(!gone) message.Text=progress=job.GetProperty("text").GetString()+(percent>=0 ? "  "+percent+" %" : ""); return; }
                if(number!=said) { said=number; message.Text=say.GetProperty("text").GetString(); }
                else if(asked!=null) message.Text=asked+(askedOn ? " is on." : " is off.")+(Running ? " The game takes it at its next start." : "")+String.Concat(lacks.Except(lacked).Select(x=>" "+x));
                else if(progress!=null && message.Text==progress) message.Text="";
                progress=asked=null; lacked=lacks;
            };
            draw=()=> {
                if(gone || page!="Mods") return;
                var view=JsonSerializer.SerializeToElement(Mods.View());
                bool busy=worked=view.GetProperty("job").ValueKind==JsonValueKind.Object; if(!busy) busyFor=0;
                var installed=view.GetProperty("installed").EnumerateArray().ToList(); var lacks=ModsLack(view,installed);
                tell(view,busy,lacks);
                // Work of a moment is not worth a row that comes and goes.
                bool working=busyFor>1;
                string topNow=working+String.Join("|",new[]{"enabled","profile","profiles","clashes","unread"}.Select(x=>view.GetProperty(x).GetRawText()).Concat(lacks));
                string listNow=view.GetProperty("profile").GetRawText()+view.GetProperty("profiles").GetArrayLength()+view.GetProperty("unread").GetRawText()+String.Join("|",installed.Select(m=>String.Join(" ",new[]{"id","name","version","update","problem"}.Select(x=>m.GetProperty(x).GetRawText()))));
                if(body==null) {
                    top=ModsTop(view,working,lacks,ask); list=ModsList(view,installed,switches,askFor);
                    body=(ScrollableControl)Cards(new[]{top,list}); body.Dock=DockStyle.Fill; holder.Controls.Add(body); FitNow(body); Theme.DarkScrollBars(body);
                } else {
                    // The row in use stays at its height in the window, else the first one that is to be seen.
                    Func<Control,int> height=c=>body.PointToClient(c.PointToScreen(Point.Empty)).Y;
                    Control anchor=switches.FirstOrDefault(x=>x==ActiveControl && height(x)>=0 && height(x)<body.ClientSize.Height) ?? (body.AutoScrollPosition.Y<0 ? switches.FirstOrDefault(x=>height(x)>=0) : null);
                    int at=anchor==null ? 0 : height(anchor), index=switches.IndexOf(anchor as DarkCheck);
                    var place=body.AutoScrollPosition; bool moved=false;
                    if(topNow!=topShown) { var made=ModsTop(view,working,lacks,ask); swap(top,made); top=made; moved=true; }
                    if(listNow!=listShown) { var made=ModsList(view,installed,switches,askFor); swap(list,made); list=made; moved=true; anchor=index>=0 && index<switches.Count ? switches[index] : null; }
                    if(moved) {
                        body.PerformLayout();
                        if(anchor==null) body.AutoScrollPosition=new Point(-place.X,-place.Y);
                        else if(height(anchor)!=at) body.AutoScrollPosition=new Point(-body.AutoScrollPosition.X,-body.AutoScrollPosition.Y+height(anchor)-at);
                    }
                }
                topShown=topNow; listShown=listNow; setting=true;
                for(int i=0;i<switches.Count;i++) { bool on=installed[i].GetProperty("on").GetBoolean(); if(switches[i].Checked!=on) switches[i].Checked=on; string text=ModSays(installed[i]); if(switches[i].Text!=text) switches[i].Text=text; }
                setting=false;
            };
            draw();
            // The work is done on another thread; the list is read again while it lasts and just after.
            var timer=new Timer { Interval=250 }; int ticks=0;
            timer.Tick+=(s,e)=> {
                try {
                    if(gone) {
                        // The page was left while work went on: how it ended is said all the same. (A new Mods page says it itself.)
                        if(!IsDisposed && page!="Mods") { if(Mods.Busy) return; var view=JsonSerializer.SerializeToElement(Mods.View()); tell(view,false,ModsLack(view,view.GetProperty("installed").EnumerateArray().ToList())); }
                        timer.Dispose(); return;
                    }
                    if(Mods.Busy) busyFor++;
                    if(worked || Mods.Busy || ++ticks%16==0) draw();
                } catch(IOException) { } catch(UnauthorizedAccessException) { }
            };
            timer.Start(); holder.Disposed+=(s,e)=>{ gone=true; if(IsDisposed || Disposing || !worked && !Mods.Busy) timer.Dispose(); };
            return Page("Mods",ModsElsewhere,holder);
        }
        const string SavesElsewhere="The full launcher finds the saves of other builds, copies them and puts backups back.";
        /// Play can refuse to start and send the player to "Game files, Saves from another build". What it
        /// asks for there is in this window too: put a copy that was cut short back, or leave another
        /// build's folder. Through WebSaves, like the full launcher.
        void SavesRow(TableLayoutPanel rows) {
            var said=Label(SavesElsewhere,9.25f,false,Theme.Muted);
            string request=null; PillButton act=null; Action show=null;
            // Not now: after it the page can be drawn anew, and with it the button that was pressed.
            act=Action("Put back",()=>BeginInvoke(new Action(()=> {
                if(request==null) return;
                Apply(()=>WebSaves(JsonSerializer.SerializeToElement(new { kind="saves", action=request })));
                if(!act.IsDisposed) show();
            })),true);
            show=()=> {
                SavesReadCut();
                request=savesUnfinished!=null ? "mend" : SavesShared ? "own" : null;
                said.Text=savesUnfinished!=null ? "The last copy of saves into "+savesCut+" was cut short. Put back what was there before it, or the game does not start."
                    : savesUnsure ?? (SavesShared ? "The game uses the saves in "+install.Data(profile)+", another build's folder. Liveleek's own are in "+SavesHome()+"." : SavesElsewhere);
                act.Text=request=="own" ? "Use Liveleek's own" : "Put back"; act.Visible=request!=null;
            };
            show();
            if(request==null) { Row(rows,"Saves from another build",said); rows.SetColumnSpan(said,2); } else WideRow(rows,"Saves from another build",said,act);
        }
        DarkCheck ModSwitch(string name,bool on,string text,Action<bool> change) {
            var box=new DarkCheck { Text=text, AccessibleName=name, Checked=on, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            box.CheckedChanged+=(s,e)=>change(box.Checked);
            return box;
        }
        static string ModSays(JsonElement mod) {
            string update=mod.GetProperty("update").GetString();
            return (mod.GetProperty("on").GetBoolean() ? "On" : "Off")+"  ·  version "+mod.GetProperty("version").GetString()+(update!=null ? "  ·  "+update+" is out" : "");
        }
        static List<string> ModsLack(JsonElement view,List<JsonElement> installed) {
            // Without the internet the list of PortWatch gives no names; a mod that is only off has its own here.
            Func<JsonElement,string> name=m=> { string id=m.GetProperty("id").GetString(); return installed.Where(x=>x.GetProperty("id").GetString()==id).Select(x=>x.GetProperty("name").GetString()).FirstOrDefault() ?? m.GetProperty("name").GetString(); };
            return view.GetProperty("missing").EnumerateArray().Select(m=>String.Join(", ",m.GetProperty("by").EnumerateArray().Select(x=>x.GetString()))+" needs "+name(m)+", which is not there or off.")
                .Concat(installed.Where(m=>m.GetProperty("absent").GetBoolean()).Select(m=>"The files of "+m.GetProperty("name").GetString()+" are not on this PC.")).ToList();
        }
        static readonly Color ModsBad=Color.FromArgb(255,130,165);
        static Label ModWords(string text,Color? color=null) { return Label(text,9.25f,false,color ?? Theme.Muted); }
        Control ModsTop(JsonElement view,bool working,List<string> lacks,Action<object> ask) {
            string profileId=view.GetProperty("profile").GetString();
            var profiles=view.GetProperty("profiles").EnumerateArray().ToList(); bool enabled=view.GetProperty("enabled").GetBoolean();
            var top=Rows(); Columns(top); top.AccessibleName="Mods";
            Row(top,"Use mods",ModSwitch("Use mods",enabled,enabled ? "The game starts with the mods below" : "The game starts without mods",on=>ask(new { kind="mods", action="switch", value=on })));
            // A profile that is left out is not "none": its mods seemed to be gone.
            Action unread=()=>Row(top,profiles.Count==0 ? "Mod profile" : "Another mod profile",ModWords("One is there and cannot be read: its file profile.json is damaged, or another program holds it. Its mods are still on this PC. Put a copy of the file back, or make a new profile in the full launcher.",ModsBad),
                Action("Open profiles",()=>Apply(()=>System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(Mods.Store.ProfilesRoot) { UseShellExecute=true })?.Dispose())));
            bool left=view.GetProperty("unread").GetBoolean();
            if(profiles.Count==0) { if(left) unread(); else Row(top,"Mod profile",ModWords("None yet. The full launcher makes one with the first mod.")); }
            else {
                var folder=Action("Open folder",()=>ask(new { kind="mods", action="folder" })); folder.Enabled=profileId!=null;
                var names=new DarkCombo { DropDownStyle=ComboBoxStyle.DropDownList, Font=Theme.Font(8.75f), FlatStyle=FlatStyle.Flat, AccessibleName="Mod profile" };
                foreach(var p in profiles) names.Items.Add(p.GetProperty("name").GetString()+"  ·  "+p.GetProperty("on").GetInt32()+" of "+p.GetProperty("count").GetInt32()+" on");
                names.SelectedIndex=profiles.FindIndex(p=>p.GetProperty("id").GetString()==profileId);
                names.SelectionChangeCommitted+=(s,e)=> { if(names.SelectedIndex>=0) ask(new { kind="mods", action="profile", id=profiles[names.SelectedIndex].GetProperty("id").GetString() }); };
                Row(top,"Mod profile",names,folder);
                if(left) unread();
            }
            // Always there, so that the list under it does not move when a mod is switched.
            if(working) Row(top,"What they need",ModWords("Wait until this is done. What happens is said at the bottom of the window.",Theme.Text),Action("Stop",()=>ask(new { kind="mods", action="stop" })));
            else if(lacks.Count>0) Row(top,"What they need",ModWords(String.Join(Environment.NewLine,lacks)+Environment.NewLine+"Repair downloads it.",ModsBad),Action("Repair",()=>ask(new { kind="mods", action="repair" }),true));
            else if(profileId!=null) Row(top,"What they need",ModWords("Nothing is missing."));
            var clashes=view.GetProperty("clashes").EnumerateArray().ToList();
            if(clashes.Count>0) Row(top,"Same file twice",ModWords(String.Join(Environment.NewLine,clashes.Take(6).Select(c=>c.GetProperty("file").GetString()+": the one of "+c.GetProperty("used").GetString()+" is used, not "+c.GetProperty("other").GetString()+"'s."))));
            return top;
        }
        Control ModsList(JsonElement view,List<JsonElement> installed,List<DarkCheck> switches,Action<object,string,bool> ask) {
            var list=Rows(); Columns(list); list.AccessibleName="Installed mods"; switches.Clear();
            if(installed.Count==0) Row(list,"Installed mods",ModWords(view.GetProperty("profile").GetString()==null && view.GetProperty("profiles").GetArrayLength()>0 ? "Choose a mod profile above." : view.GetProperty("unread").GetBoolean() ? "Not known: the mod profile cannot be read." : "No mods are installed. "+ModsElsewhere));
            foreach(var mod in installed) {
                string id=mod.GetProperty("id").GetString(), name=mod.GetProperty("name").GetString(), problem=mod.GetProperty("problem").GetString();
                var box=ModSwitch(name,mod.GetProperty("on").GetBoolean(),ModSays(mod),value=>ask(new { kind="mods", action="toggle", id, value },name,value));
                switches.Add(box); Row(list,name,box);
                if(problem!=null) Row(list,"",ModWords("Did not load last time. "+problem,ModsBad));
            }
            return list;
        }
    }

    /// A label that asks for its height at a little less than its width. At the very edge Windows
    /// measures one line and draws two, of which the second was cut off.
    internal sealed class Words : Label {
        /// The height the text takes at the width the label has, as Windows Forms breaks its lines.
        internal int Whole() { return base.GetPreferredSize(new Size(Math.Max(1,Width-3),0)).Height; }
        public override Size GetPreferredSize(Size proposed) {
            if(DarkCombo.Headless || !AutoSize) return base.GetPreferredSize(proposed);
            if(MaximumSize.Width>0 && (proposed.Width<=1 || proposed.Width>MaximumSize.Width)) proposed.Width=MaximumSize.Width;
            if(proposed.Width<=20 || proposed.Width>20000) return base.GetPreferredSize(proposed);
            int spare=(int)(8*Theme.Scale(this)); var size=base.GetPreferredSize(new Size(proposed.Width-spare,proposed.Height));
            return new Size(Math.Min(proposed.Width,size.Width+spare),size.Height);
        }
    }

    /// A line that can be pressed, with the keyboard too when TabStop is on: Tab reaches it, Enter or
    /// Space press it.
    internal sealed class LinkWords : Label {
        internal LinkWords() { SetStyle(ControlStyles.Selectable,true); AutoEllipsis=true; UseMnemonic=false; Cursor=Cursors.Hand; }
        protected override void OnKeyDown(KeyEventArgs e) { if(TabStop && (e.KeyCode==Keys.Enter || e.KeyCode==Keys.Space)) { e.SuppressKeyPress=true; OnClick(EventArgs.Empty); return; } base.OnKeyDown(e); }
        protected override void OnGotFocus(EventArgs e) { base.OnGotFocus(e); Invalidate(); }
        protected override void OnLostFocus(EventArgs e) { base.OnLostFocus(e); Invalidate(); }
        protected override void OnPaint(PaintEventArgs e) { base.OnPaint(e); if(Focused) ControlPaint.DrawFocusRectangle(e.Graphics,ClientRectangle,Theme.Cyan,Color.Transparent); }
    }

    /// The line at the bottom of the window. A label ends at the first word that is longer than the
    /// line, and a path is one word; here that is broken too.
    internal sealed class MessageLine : Label {
        const TextFormatFlags How=TextFormatFlags.WordBreak|TextFormatFlags.TextBoxControl|TextFormatFlags.NoPrefix;
        internal static int Need(Label line) { return TextRenderer.MeasureText(line.Text,line.Font,new Size(Math.Max(1,line.Width-line.Padding.Horizontal),Int32.MaxValue),How).Height; }
        protected override void OnPaint(PaintEventArgs e) {
            int need=Need(this); var room=Rectangle.FromLTRB(Padding.Left,Math.Max(0,(Height-need)/2),Width-Padding.Right,Height);
            TextRenderer.DrawText(e.Graphics,Text,Font,room,ForeColor,How|TextFormatFlags.EndEllipsis);
        }
    }

    /// The list of the Game and Advanced tabs in the window's own colours.
    internal sealed class DarkList : ListBox {
        internal DarkList() {
            DrawMode=DrawMode.OwnerDrawFixed; IntegralHeight=false; BorderStyle=BorderStyle.None;
            BackColor=Theme.Card; ForeColor=Theme.Text; Font=Theme.Font(9);
        }
        void Rows() { ItemHeight=(int)Math.Round(24*Theme.Scale(this)); }
        protected override void OnHandleCreated(EventArgs e) { base.OnHandleCreated(e); Rows(); }
        protected override void OnDpiChangedAfterParent(EventArgs e) { base.OnDpiChangedAfterParent(e); Rows(); }
        protected override void OnGotFocus(EventArgs e) { base.OnGotFocus(e); Invalidate(); }
        protected override void OnLostFocus(EventArgs e) { base.OnLostFocus(e); Invalidate(); }
        protected override void OnDrawItem(DrawItemEventArgs e) {
            if(e.Index<0 || e.Index>=Items.Count) return;
            bool selected=(e.State & DrawItemState.Selected)!=0; float z=Theme.Scale(this);
            using(var fill=new SolidBrush(selected ? Color.FromArgb(58,40,88) : BackColor)) e.Graphics.FillRectangle(fill,e.Bounds);
            if(selected) using(var mark=new SolidBrush(Focused ? Theme.Cyan : Theme.Violet)) e.Graphics.FillRectangle(mark,e.Bounds.Left,e.Bounds.Top,3*z,e.Bounds.Height);
            var text=Rectangle.FromLTRB(e.Bounds.Left+(int)(10*z),e.Bounds.Top,e.Bounds.Right-(int)(4*z),e.Bounds.Bottom);
            TextRenderer.DrawText(e.Graphics,GetItemText(Items[e.Index]),Font,text,selected ? Color.White : ForeColor,TextFormatFlags.Left|TextFormatFlags.VerticalCenter|TextFormatFlags.EndEllipsis|TextFormatFlags.NoPrefix);
        }
    }

    /// Windows' folder for temporary files (TEMP). .NET writes to it before the first window, so one
    /// that cannot be used ended the launcher with "Could not find a part of the path ...".
    internal static class TemporaryFolder {
        /// No folder for temporary files at all: the full launcher cannot open.
        internal static bool None;
        internal static bool Usable(string folder) {
            if(String.IsNullOrWhiteSpace(folder)) return false;
            try {
                Directory.CreateDirectory(folder);
                string file=Path.Combine(folder,"liveleek-"+Guid.NewGuid().ToString("N")+".tmp");
                using(var made=new FileStream(file,FileMode.CreateNew,FileAccess.Write,FileShare.None,4096,FileOptions.DeleteOnClose)) { made.WriteByte(1); made.Flush(true); }
                return true;
            } catch(Exception e) when(e is IOException || e is UnauthorizedAccessException || e is ArgumentException || e is NotSupportedException) { return false; }
        }
        /// Null when all is well. Else another folder is used until this launcher closes, and what is
        /// returned says so.
        internal static string Ready(Install install) {
            return Ready(Path.GetTempPath(),new[]{ Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"Temp"), Path.Combine(install.Root,"temp") },
                folder=>{ Environment.SetEnvironmentVariable("TEMP",folder); Environment.SetEnvironmentVariable("TMP",folder); });
        }
        internal static string Ready(string windows,string[] others,Action<string> use) {
            None=false;
            if(Usable(windows)) return null;
            string bad=windows.TrimEnd('\\'), help=" To mend it, look at the Windows variable TEMP, allow writing to that folder, or free some space.";
            foreach(string other in others) if(Path.IsPathRooted(other) && Usable(other)) { use(other); return "The temporary folder "+bad+" cannot be used. Liveleek uses "+other+" for now."+help; }
            None=true;
            return "The temporary folder "+bad+" cannot be used, and no other was found."+help;
        }
        /// What there is to say at the start, both when there are both: settings that could not be read
        /// are not to be found out later.
        internal static string With(string notice,string temporary) { return notice==null ? temporary : temporary==null ? notice : notice+" "+temporary; }
        /// Windows' own look of controls needs a temporary file. Without one the window opens all the same.
        internal static void Styles() {
            try { Application.EnableVisualStyles(); } catch(Exception e) when(None && (e is IOException || e is UnauthorizedAccessException)) { }
        }
    }
}
