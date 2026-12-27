using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text.Json;
using System.Windows.Forms;

namespace Liveleek {
    // The classic window: no page empty, nothing cut off or outside its place, no button type that
    // leaves what was drawn before it (ControlStyles.Opaque). At the smallest, the usual and a large
    // size, at 100, 125 and 150 %. The windows stand outside every screen and do not take the keyboard.
    internal static class ClassicTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Classic window: "+message+"."); }
        static readonly MethodInfo Style=typeof(Control).GetMethod("GetStyle",BindingFlags.Instance|BindingFlags.NonPublic);
        internal static bool Opaque(Control c) { return (bool)Style.Invoke(c,new object[]{ControlStyles.Opaque}); }

        internal static readonly string Long="The temporary folder D:\\"+new string('x',150)+" cannot be used. Liveleek uses D:\\Games\\temp for now. To mend it, look at the Windows variable TEMP, allow writing to that folder, or free some space.";

        /// Every button type of this program, also one that no page uses yet.
        static int Buttons() {
            var types=typeof(Launcher).Assembly.GetTypes().Where(t=>typeof(ButtonBase).IsAssignableFrom(t) && !t.IsAbstract).ToList();
            Require(types.Contains(typeof(PillButton)) && types.Contains(typeof(DarkCheck)),"the button types are not found");
            foreach(var type in types) using(var made=(Control)Activator.CreateInstance(type,true))
                Require(!Opaque(made),type.Name+" is ControlStyles.Opaque: Windows clears nothing under it, and the page before shows through");
            // The test itself: a Windows button is Opaque and is found to be.
            using(var plain=new Button()) Require(Opaque(plain),"the test does not see an Opaque button");
            return types.Count;
        }
        static void Temporary(string root) {
            string file=Path.Combine(root,"a-file"), good=Path.Combine(root,"other temp"), used=null; File.WriteAllText(file,"");
            Require(TemporaryFolder.Ready(root,new[]{good},x=>used=x)==null && used==null,"a usable temporary folder is refused");
            string said=TemporaryFolder.Ready(Path.Combine(file,"t")+"\\",new[]{"Temp",Path.Combine(file,"u"),good},x=>used=x);
            Require(used==good && !TemporaryFolder.None && said.Contains(Path.Combine(file,"t")+" cannot be used") && said.Contains(good) && said.Contains("TEMP"),"an unusable temporary folder is not named, or no other is used");
            Require(TemporaryFolder.Ready(Path.Combine(file,"t"),new[]{Path.Combine(file,"u")},x=>used=x).Contains("no other") && TemporaryFolder.None,"no temporary folder at all is not said");
            TemporaryFolder.None=false;
            Require(Directory.GetFiles(root,"liveleek-*").Length==0 && Directory.GetFiles(good).Length==0,"the check of the temporary folder leaves files");
        }

        /// Many mods, so that the list scrolls; the sixth needs the fourth.
        static Install Many(string root,out Profile profile) {
            var install=MadeUp(root,out profile); var mods=new ModStore(root); var made=mods.Create("Many");
            for(int i=1;i<=20;i++) {
                string id="mod-"+i, folder=Path.Combine(root,"mods","library",id,"1.0"); Directory.CreateDirectory(Path.Combine(folder,"files","mods"));
                made.Mods.Add(new ProfileMod { Id=id, Name="Mod number "+i, Version="1.0", Enabled=true });
                File.WriteAllText(Path.Combine(folder,"files","mods",id+".asi"),"inert"+i);
                File.WriteAllText(Path.Combine(folder,"mod.json"),new JsonCodec().Serialize(new LibraryMod { Id=id, Name="Mod number "+i, Version="1.0", Files=new List<string>{"mods/"+id+".asi"}, Needs=i==6 ? new List<string>{"mod-4"} : new List<string>() }));
            }
            mods.Save(made); profile.ModProfile=made.Id; install.Save(profile); return install;
        }
        /// A made-up install: a game, the DLLs' names, and a mod profile with four mods.
        internal static Install MadeUp(string root,out Profile profile) {
            var install=new Install(root);
            Action<string,string> put=(path,text)=>{ string full=Path.Combine(root,path); Directory.CreateDirectory(Path.GetDirectoryName(full)); File.WriteAllText(full,text); };
            put("bin\\larp.exe","inert"); put("bin\\shader-replace\\test.dxil","inert");
            foreach(string dll in new[]{"nvngx_dlss.dll","nvngx_dlssg.dll","nvngx_dlssd.dll"}) put("bin\\dlss\\"+dll,"inert");
            profile=new Profile { Game="Game" };
            string exe=install.GameExe(profile); Directory.CreateDirectory(Path.GetDirectoryName(exe)); File.WriteAllText(exe,"inert");
            var mods=new ModStore(root); var made=mods.Create("Evening drive");
            foreach(var (id,name,version,on) in new[]{("rain","Rain on glass","1.4.0",true),("radio","Pirate radio","v0.9.2",true),("menu","A menu with quite a long name that needs a second line","2026.12.1",false),("gone","Lost files","1.0",true)}) {
                made.Mods.Add(new ProfileMod { Id=id, Name=name, Version=version, Enabled=on });
                if(id=="gone") continue;
                put("mods\\library\\"+id+"\\"+version+"\\files\\mods\\"+id+".asi","inert");
                put("mods\\library\\"+id+"\\"+version+"\\mod.json",new JsonCodec().Serialize(new LibraryMod { Id=id, Name=name, Version=version, Files=new List<string>{"mods/"+id+".asi"}, Needs=new List<string>() }));
            }
            mods.Save(made); profile.ModProfile=made.Id; install.Save(profile);
            return install;
        }

        internal static string Run(string folder) {
            string root=Path.Combine(folder,"classic-"+Guid.NewGuid().ToString("N")); Directory.CreateDirectory(root);
            bool headless=DarkCombo.Headless; float zoom=Theme.Zoom; int seen=0; var faults=new List<string>();
            // No list from the internet.
            var route=ModCatalog.Reroute; ModCatalog.Reroute=_=>new Uri("http://127.0.0.1:9/");
            try {
                int types=Buttons(); Temporary(root);
                DarkCombo.Headless=false;
                Profile profile; var install=MadeUp(Path.Combine(root,"install"),out profile);
                foreach(int percent in new[]{100,125,150}) foreach(var size in new[]{new Size(890,650),new Size(1200,684),new Size(1900,1000)}) {
                    using(var probe=new Control()) Theme.Zoom=percent/100f/(probe.DeviceDpi/96f);
                    using(var window=new Launcher(install,profile,null)) { seen+=window.ClassicLook(size,percent,faults); }
                }
                using(var window=new Launcher(install,profile,null)) window.ClassicMods(install);
                using(var window=new Launcher(install,profile,null)) window.ClassicSaves(Path.Combine(root,"other build","data"));
                foreach(int percent in new[]{100,125}) {
                    using(var probe=new Control()) Theme.Zoom=percent/100f/(probe.DeviceDpi/96f);
                    Profile many; var other=Many(Path.Combine(root,"many-"+percent),out many);
                    using(var window=new Launcher(other,many,null)) window.ClassicManyMods(other,percent==100 ? new Size(1200,684) : new Size(890,650));
                    using(var window=new Launcher(other,many,null)) window.ClassicKeyboard(other);
                }
                Require(TemporaryFolder.With("a","b")=="a b" && TemporaryFolder.With(null,"b")=="b" && TemporaryFolder.With("a",null)=="a" && TemporaryFolder.With(null,null)==null,"of damaged settings and a bad temporary folder only one is said");
                Require(faults.Count==0,faults.Count+" faults ("+String.Join(", ",Launcher.ClassicTook.Select(x=>x.Key+" "+x.Value+" ms"))+"): "+String.Join("; ",faults.Distinct().Take(40)));
                // Empty as well: a first start without a game, a profile or mods.
                Theme.Zoom=zoom; using(var window=new Launcher(new Install(Path.Combine(root,"nothing")),new Profile(),Long)) seen+=window.ClassicLook(new Size(890,650),100,faults);
                Require(faults.Count==0,"without anything installed: "+String.Join("; ",faults.Distinct().Take(20)));
                return "PASS (1.3.58, classic window): "+types+" button types not Opaque, "+seen+" views (pages, Settings tabs, wizard steps; three sizes; 100, 125 and 150 %) with nothing empty, cut off or outside its place, mods switched in a list that scrolls without moving it or losing the keyboard, saves put back, an unusable temporary folder said in words. Slowest page openings: "+String.Join(", ",Launcher.ClassicTook.Select(x=>x.Key+" "+x.Value+" ms"))+".";
            } finally { ModCatalog.Reroute=route; Theme.Zoom=zoom; DarkCombo.Headless=headless; try { Directory.Delete(root,true); } catch(IOException) { } catch(UnauthorizedAccessException) { } }
        }
    }

    internal sealed partial class Launcher {
        bool aside;
        internal static readonly Dictionary<string,long> ClassicTook=new Dictionary<string,long>();
        /// A test's window does not take the keyboard.
        protected override bool ShowWithoutActivation { get { return aside; } }
        void Aside(Size at96) {
            aside=true; ShowInTaskbar=false; StartPosition=FormStartPosition.Manual; Location=new Point(-20000,-20000);
            MinimumSize=Size.Empty; Size=new Size(Px(at96.Width),Px(at96.Height)); Show(); Application.DoEvents();
        }
        internal int ClassicLook(Size at96,int percent,List<string> faults) {
            Aside(at96); int seen=0; Message(at96+", "+percent+" %, at the start",faults);
            Action<string> look=name=> {
                PerformLayout(); Application.DoEvents(); seen++;
                string at=name+" at "+at96.Width+"x"+at96.Height+", "+percent+" %: ";
                int parts=0; Look(main,at,faults,ref parts); if(parts<4) faults.Add(at+"empty ("+parts+" parts)");
                int side=0; Look(sidebar,at,faults,ref side);
            };
            foreach(string name in LauncherPages) {
                var clock=System.Diagnostics.Stopwatch.StartNew(); ShowPage(name); Application.DoEvents(); ClassicTook[name]=Math.Max(clock.ElapsedMilliseconds,ClassicTook.TryGetValue(name,out var most) ? most : 0); look(name);
                if(name!="Settings" && name!="Setup") continue;
                foreach(string tab in name=="Settings" ? new[]{"Launch","Display","Performance","Game","Controls","Advanced"} : new[]{"2. Base FPS","3. Frame generation","4. Windows","5. Review & apply","Manual & Tools"}) {
                    var button=Every(main).OfType<PillButton>().FirstOrDefault(b=>b.Text==tab);
                    if(button==null) { faults.Add(name+" has no "+tab); continue; }
                    button.WebClick(); look(name+", "+tab);
                }
            }
            // A long message at the bottom of the window: all of it.
            string before=message.Text; message.Text=ClassicTests.Long; PerformLayout(); Application.DoEvents(); Message(at96+", "+percent+" %",faults); message.Text=before;
            return seen;
        }
        void Message(string where,List<string> faults) { if(MessageLine.Need(message)>message.Height) faults.Add(where+": a long message is cut off ("+MessageLine.Need(message)+" of "+message.Height+")"); }
        static IEnumerable<Control> Every(Control at) { foreach(Control c in at.Controls) { yield return c; foreach(var inner in Every(c)) yield return inner; } }
        /// Counts what a player can read or press, and names what is cut off.
        static void Look(Control at,string where,List<string> faults,ref int parts) {
            foreach(Control c in at.Controls) {
                if(!c.Visible) continue;
                string text=c is PillButton named ? named.DisplayText ?? c.Text : c.Text, who=c.GetType().Name+" \""+(text.Length>50 ? text.Substring(0,50) : text)+"\"";
                if(c is ButtonBase && ClassicTests.Opaque(c)) faults.Add(where+who+" is Opaque");
                if(c is Label || c is ButtonBase || c is ComboBox || c is TextBoxBase || c is ListBox) parts++;
                if((c is ButtonBase || c is ComboBox || c is TextBoxBase || c is ListBox) && (c.Width<Math.Min(20,c.PreferredSize.Width) || c.Height<8)) faults.Add(where+who+" "+c.Bounds+" is there and cannot be seen");
                // Outside its place: below the edge only where nothing scrolls.
                bool scrolls=at is ScrollableControl s && s.AutoScroll;
                if((c.Dock!=DockStyle.Fill || at is TableLayoutPanel) && c.Width>1 && c.Height>1 && (c.Right>at.ClientSize.Width+1 && !scrolls || c.Bottom>at.ClientSize.Height+1 && !scrolls || c.Left<-1 && !scrolls))
                    faults.Add(where+who+" "+c.Bounds+" is outside "+at.GetType().Name+" "+at.ClientSize);
                if(text.Trim().Length>0 && (c is Label || c is PillButton)) {
                    var room=c.ClientSize; room.Width-=c.Padding.Horizontal; room.Height-=c.Padding.Vertical;
                    var pill=c as PillButton; if(pill!=null && (pill.IconOnly || pill.LaunchPresentation)) continue;
                    if(pill!=null) room.Width-=(int)((pill.SideNavigation ? 47 : 9)*Theme.Scale(c));
                    if(c is Words words && words.AutoSize) { if(words.Whole()>c.Height) faults.Add(where+who+" needs a height of "+words.Whole()+" and has "+c.Height); continue; }
                    var need=TextRenderer.MeasureText(text,c.Font,new Size(Math.Max(1,room.Width),Int32.MaxValue),(pill==null ? TextFormatFlags.WordBreak|TextFormatFlags.TextBoxControl : TextFormatFlags.SingleLine)|TextFormatFlags.NoPrefix);
                    if(need.Width>room.Width+2 || need.Height>room.Height+2) faults.Add(where+who+" needs "+need+" and has "+room);
                }
                if(c is ComboBox box && c.Height<box.Font.Height+4) faults.Add(where+who+" is lower than its text");
                Look(c,where,faults,ref parts);
            }
        }
        /// The Mods page's own switches, on made-up mods.
        internal void ClassicMods(Install install) {
            Action<bool,string> require=(ok,what)=>{ if(!ok) throw new Exception("Classic window, Mods: "+what+"."); };
            Aside(new Size(1200,684)); ShowPage("Mods"); Application.DoEvents();
            Func<string,DarkCheck> box=name=>Every(main).OfType<DarkCheck>().FirstOrDefault(c=>c.AccessibleName==name);
            Action wait=()=>{ for(int i=0;i<200 && (i<3 || Mods.Busy);i++) { Application.DoEvents(); System.Threading.Thread.Sleep(20); } System.Threading.Thread.Sleep(600); Application.DoEvents(); };
            require(box("Rain on glass")!=null && box("Rain on glass").Checked && !box("A menu with quite a long name that needs a second line").Checked,"the installed mods are not listed");
            require(Every(main).OfType<PillButton>().Any(b=>b.Text=="Repair" && b.Enabled),"missing files are not said");
            box("Rain on glass").Checked=false; wait();
            require(!Mods.Active.Find("rain").Enabled && !box("Rain on glass").Checked,"a mod is not switched off");
            box("Use mods").Checked=!profile.ModsEnabled; wait();
            require(install.Read().ModsEnabled==profile.ModsEnabled && box("Use mods").Checked==profile.ModsEnabled,"the switch for all mods is not saved");
            ShowPage("Play"); Application.DoEvents();
        }
        /// A list that scrolls: the mod that was switched stays under the pointer and with the keyboard, and
        /// the line at the bottom ends with what was done.
        internal void ClassicManyMods(Install install,Size size) {
            Action<bool,string> require=(ok,what)=>{ if(!ok) throw new Exception("Classic window, many mods: "+what+" (the line at the bottom: "+message.Text+")."); };
            Aside(size); ShowPage("Mods"); Application.DoEvents();
            Func<int,DarkCheck> box=n=>Every(main).OfType<DarkCheck>().FirstOrDefault(c=>c.AccessibleName=="Mod number "+n);
            var body=(ScrollableControl)box(1).Parent; while(!body.AutoScroll) body=(ScrollableControl)body.Parent;
            Func<int,int> height=n=>PointToClient(box(n).PointToScreen(Point.Empty)).Y;
            Action<Func<bool>> until=done=>{ var clock=System.Diagnostics.Stopwatch.StartNew(); do { Application.DoEvents(); System.Threading.Thread.Sleep(10); } while((clock.ElapsedMilliseconds<150 || !done()) && clock.ElapsedMilliseconds<8000); };
            Action<int,bool> press=(n,on)=> {
                // Like a mouse: the button is pressed in its window, not told.
                var b=box(n); var at=(IntPtr)((b.Height/2<<16)|12); PostMessage(b.Handle,0x201,(IntPtr)1,at); PostMessage(b.Handle,0x202,IntPtr.Zero,at);
                until(()=>!Mods.Busy && Mods.Active.Find("mod-"+n).Enabled==on && message.Text.StartsWith("Mod number "+n+" is"));
            };
            require(body.VerticalScroll.Visible,"the list does not scroll, so this proves nothing");
            foreach(int n in new[]{4,10,19}) {
                body.AutoScrollPosition=new Point(0,n==4 ? 0 : 100000); if(n==10) body.AutoScrollPosition=new Point(0,-body.AutoScrollPosition.Y-Px(120));
                Application.DoEvents(); foreach(bool on in new[]{false,true}) {
                    int before=height(n), scroll=body.AutoScrollPosition.Y; var control=box(n); press(n,on);
                    require(Mods.Active.Find("mod-"+n).Enabled==on && box(n).Checked==on && box(n).Text.StartsWith(on ? "On" : "Off"),"mod "+n+" is not switched");
                    require(Math.Abs(height(n)-before)<=1,"mod "+n+" moved from "+before+" to "+height(n)+" when it was switched");
                    require(message.Text.StartsWith("Mod number "+n+(on ? " is on." : " is off.")),"the end of the work is not said");
                    require(n!=4 || on || message.Text.Contains("Mod number 6 needs Mod number 4") && Every(main).OfType<PillButton>().Any(b=>b.Text=="Repair"),"what another mod lacks now is not said");
                    require(ActiveControl==box(n) && box(n)==control,"the keyboard left mod "+n+" for "+(Called(ActiveControl) ?? "nothing"));
                    SelectNextControl(ActiveControl,true,true,true,true); require(ActiveControl==box(n+1),"Tab after mod "+n+" goes to "+(Called(ActiveControl) ?? "nothing"));
                }
            }
            // The parts that are drawn anew keep the keyboard too, and the switch of all mods goes back when it is refused.
            var all=Every(main).OfType<DarkCheck>().First(c=>c.AccessibleName=="Use mods"); bool was=profile.ModsEnabled; ActiveControl=all; all.Checked=!was; until(()=>Called(ActiveControl)=="Use mods" && ActiveControl!=all);
            require(profile.ModsEnabled!=was && Called(ActiveControl)=="Use mods" && ActiveControl!=all && ((DarkCheck)ActiveControl).Checked!=was,"the switch for all mods loses the keyboard");
            // While work goes on: what is asked is refused, the switch goes back, Stop comes and goes; and how it ended is said on another page too.
            using(var hold=new System.Threading.ManualResetEventSlim()) {
                Mods.Run("Repairing",null,stop=>{ hold.Wait(); throw new IOException("The repair failed."); });
                until(()=>Every(main).OfType<PillButton>().Any(b=>b.Text=="Stop")); require(Every(main).OfType<PillButton>().Any(b=>b.Text=="Stop") && message.Text=="Repairing","long work is not shown");
                ActiveControl=box(2); box(2).Checked=false; until(()=>box(2).Checked); require(box(2).Checked && Mods.Active.Find("mod-2").Enabled && ActiveControl==box(2),"a switch that is refused does not go back");
                ShowPage("Play"); hold.Set(); until(()=>message.Text=="The repair failed."); require(message.Text=="The repair failed.","work that failed after the page was left is not said");
            }
            // A profile that cannot be read is not "none".
            foreach(string folder in Directory.GetDirectories(Mods.Store.ProfilesRoot)) File.WriteAllText(Path.Combine(folder,"profile.json"),"{ broken");
            ShowPage("Mods"); Application.DoEvents(); var words=String.Join(" ",Every(main).OfType<Label>().Select(x=>x.Text));
            var faults=new List<string>(); int parts=0; Look(main,"unreadable profile: ",faults,ref parts); require(faults.Count==0,String.Join("; ",faults));
            require(words.Contains("cannot be read") && words.Contains("still on this PC") && !words.Contains("None yet") && !words.Contains("No mods are installed"),"a mod profile that cannot be read is shown as none");
        }
        /// Older faults: Tab wiped the controls text, the wizard and Play lost the keyboard, a save that is
        /// not allowed was said without advice, a search without a result kept the setting before.
        internal void ClassicKeyboard(Install install) {
            Action<bool,string> require=(ok,what)=>{ if(!ok) throw new Exception("Classic window, keyboard: "+what+" (at "+(Called(ActiveControl) ?? ActiveControl?.GetType().Name ?? "nothing")+", the line at the bottom: "+message.Text+")."); };
            Action pump=()=>{ for(int i=0;i<15;i++) { Application.DoEvents(); System.Threading.Thread.Sleep(10); } };
            Func<string,PillButton> button=text=>Every(main).OfType<PillButton>().First(b=>b.Text==text);
            Aside(new Size(1200,684)); File.WriteAllText(install.ControlFile(profile),"[keyboard]\r\nforward = W\r\n");
            settingsTab="Controls"; ShowPage("Settings"); pump();
            var editor=Every(main).OfType<TextBox>().First(x=>x.Multiline); string text=editor.Text; editor.Focus(); pump();
            require(editor.Focused && text.Contains("forward"),"the controls text cannot be reached"); PostControllerKey(editor.Handle,Keys.Tab); pump();
            require(editor.Text==text && ActiveControl==button("Save controls"),"Tab in the controls text changes it or does not go on to Save");
            button("Save controls").WebClick(); require(message.Text=="Saved","saving the controls is not said"); ShowPage("Files"); require(message.Text=="","\"Saved\" stays on another page");

            wizStep=0; ShowPage("Setup"); pump(); int step=1;
            foreach(string next in new[]{"Next: Target FPS  →","Next: Frame Gen  →","Next: Windows  →","Next: Review & Apply  →"}) {
                ActiveControl=button(next); button(next).WebClick(); step++; pump();
                require(ActiveControl is PillButton at && at.Selected && at.Text.StartsWith(step+". "),"the wizard loses the keyboard at step "+step);
            }
            button("← Back").Focus(); button("← Back").WebClick(); pump(); require(ActiveControl==button("← Back"),"Back in the wizard loses the keyboard"); wizStep=0;

            settingsTab="Advanced"; ShowPage("Settings"); pump(); require(Every(main).OfType<PillButton>().Any(b=>b.Text=="Apply"),"Advanced shows no setting");
            Every(main).OfType<TextBox>().First().Text="there is no such thing"; pump();
            require(!Every(main).OfType<PillButton>().Any(b=>b.Text=="Apply") && Every(main).OfType<Label>().Any(x=>x.Text.StartsWith("No setting")),"a search without a result keeps the setting before");
            Every(main).OfType<TextBox>().First().Text=""; pump(); require(Every(main).OfType<PillButton>().Any(b=>b.Text=="Apply"),"the settings do not come back after an empty search");

            ShowPage("Updates"); pump(); button("Apply update").WebClick(); require(message.Text=="Choose a Liveleek update ZIP.","applying no update is not said in plain words");

            File.SetAttributes(install.Saved,FileAttributes.ReadOnly);
            try {
                settingsTab="Launch"; ShowPage("Settings"); Every(main).OfType<DarkCheck>().First(c=>c.AccessibleName=="Ray tracing").Checked=!profile.RayTracing;
                require(message.Text.StartsWith("Not saved") && message.Text.Contains(install.Saved+".") && message.Text.Contains("Read-only") && !message.Text.Contains(".tmp"),"a save that is not allowed is not said with what to do");
            } finally { File.SetAttributes(install.Saved,FileAttributes.Normal); }

            string game=profile.Game; profile.Game=""; ShowPage("Play"); pump(); var line=Every(main).OfType<LinkWords>().First();
            require(line.TabStop && line.CanSelect && line.Text.Contains("Game files") && !Every(main).OfType<Wordmark>().First().CanSelect,"what is missing on Play cannot be reached by keyboard");
            line.Focus(); PostControllerKey(line.Handle,Keys.Enter); pump(); require(page=="Files","Enter on what is missing does not open Game files");
            require(Every(main).OfType<Label>().Any(l=>l.Text==DefenderAdvice) && button("Copy folder")!=null,"Game files does not say what to do about Windows Defender");
            // The line about a missing runtime sends the player to that advice.
            require(FixingTab(Install.RuntimeGone)=="Files","the line about a missing larp.exe does not lead to Game files");
            profile.Game=game; ShowPage("Play"); require(!Every(main).OfType<LinkWords>().First().TabStop,"a line that leads nowhere takes the keyboard");
        }
        /// What Play sends the player to Game files for: a copy cut short, and another build's folder in use.
        internal void ClassicSaves(string other) {
            Action<bool,string> require=(ok,what)=>{ if(!ok) throw new Exception("Classic window, saves: "+what+" ("+message.Text+")."); };
            Func<string,bool> press=text=>{ var b=Every(main).OfType<PillButton>().FirstOrDefault(x=>x.Text==text && x.Visible); if(b!=null) { b.WebClick(); for(int i=0;i<10;i++) { Application.DoEvents(); System.Threading.Thread.Sleep(10); } } return b!=null; };
            Func<bool> starts=()=>{ try { RefuseBrokenSaves(); return true; } catch(InvalidOperationException) { return false; } };
            var names=SaveSearch.ProcessNames; SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            try {
                Aside(new Size(890,650)); string title=Path.Combine(install.Data(profile),SavesTitle()), saves=Path.Combine(title,"saves"), work=Path.Combine(title,"import-20261201-101010-dead.tmp");
                Directory.CreateDirectory(saves); File.WriteAllText(Path.Combine(saves,"mine"),"1");
                ShowPage("Files"); require(starts() && !press("Put back") && !press("Use Liveleek's own"),"a button with nothing to do");
                Directory.CreateDirectory(Path.Combine(work,"saves")); Directory.CreateDirectory(Path.Combine(work,"storage")); File.WriteAllText(Path.Combine(work,"moving"),"20261201-101010\nsaves\nsaves\n");
                Directory.Move(saves,saves+"-backup-20261201-101010");
                ShowPage("Files"); require(!starts() && press("Put back") && starts() && File.Exists(Path.Combine(saves,"mine")) && !press("Put back"),"a copy cut short is not put back");
                string own=profile.Data; Directory.CreateDirectory(other); profile.Data=other; profile.DataBeforeUse=own; Save();
                ShowPage("Files"); require(press("Use Liveleek's own") && profile.Data==own && install.Read().Data==own && !press("Use Liveleek's own"),"another build's folder is not left");
            } finally { SaveSearch.ProcessNames=names; }
        }
    }
}
