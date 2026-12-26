using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Windows.Forms;

namespace Liveleek {
    /// A switch or short choice on Settings that is really one of the runtime's LARP_ variables
    /// (1.3.58). It reads and writes the same entry of Profile.Advanced that the Advanced page
    /// does, so both pages always agree, older profiles need no conversion, and Install.StartInfo
    /// passes it on exactly as before. Choosing the runtime's own default removes the entry.
    ///
    /// Each default and each accepted spelling was read from the runtime's source, not from the
    /// catalog text. Left on Advanced only: keys controls.ini overrides (LARP_MOUSE_INVERT_Y,
    /// LARP_WHEEL_SCROLL_INVERT, LARP_LMB_MELEE, LARP_KEYBOARD_DRIVING, LARP_VEHICLE_AUTO_CENTER),
    /// where a switch here would seem to do nothing, what the Game tab already keeps in
    /// settings.ini, and LARP_MIP_BIAS: the game asks for its upscaler's sharpness itself, which
    /// the runtime honours since 1.3.58 (LARP_TITLE_MIP_BIAS), so it is only an extra on top.
    internal sealed class Quick {
        public string Tab, Card, Key, Label, Hint;
        /// What is written for each choice; "" writes nothing (the runtime's default).
        public string[] Values;
        /// What each choice is called. Null for a switch, whose Values are { off, on }.
        public string[] Names;
        /// For each choice, the other spellings the runtime reads the same way.
        public string[][] Same;
        public bool Switch { get { return Names==null; } }

        static readonly string[] None=new string[0];
        static readonly string[] Yes={"on","true"}, No={"off","false"};

        static Quick Toggle(string tab,string card,string key,string label,string hint,string off,string on,string[] offToo=null,string[] onToo=null) {
            return new Quick { Tab=tab, Card=card, Key=key, Label=label, Hint=hint, Values=new[]{off,on}, Same=new[]{offToo ?? None,onToo ?? None} };
        }
        static Quick Pick(string tab,string card,string key,string label,string hint,params string[] valueAndName) {
            var q=new Quick { Tab=tab, Card=card, Key=key, Label=label, Hint=hint };
            q.Values=valueAndName.Where((x,i)=>i%2==0).Select(x=>x.Split('|')[0]).ToArray();
            q.Same=valueAndName.Where((x,i)=>i%2==0).Select(x=>x.Split('|').Skip(1).ToArray()).ToArray();
            q.Names=valueAndName.Where((x,i)=>i%2==1).ToArray();
            return q;
        }

        const string Picture="Picture", Window="Window and start-up", Loading="Loading and memory", Input="Devices";
        internal static readonly Quick[] All={
            // ---- Display ------------------------------------------------------------------
            Toggle("Display",Picture,"LARP_HDR","HDR output","Sends an HDR10 picture. HDR must also be switched on for the display in Windows.","","1",new[]{"0"}),
            Toggle("Display",Picture,"LARP_STRETCH","Stretch to fill the window","Fills a window that is not 16:9 instead of adding black bars. Off leaves it to the in-game F10 menu.","","1",new[]{"0"}),
            Pick("Display",Picture,"LARP_ANISO","Texture filtering","Sharper roads and floors seen at a flat angle. The cost of 16x was too small to measure on an RTX 5070.",
                "0|off|1","The game's own","2","2x","4","4x","8","8x","|16","16x"),
            Toggle("Display",Picture,"LARP_TITLE_MIP_BIAS","Full texture detail when upscaling","Keeps textures as crisp as the game means while DLSS or FSR is on. Turn off only if fine patterns shimmer.","0","",No,new[]{"1","on","true"}),
            Pick("Display",Picture,"LARP_NO_VIGNETTE","Vignette","The game's darkening toward the edges of the screen. The next start prepares the shaders again and takes longer.",
                "","The game's own","tint","No darkening, keep the edge colour","1","Removed"),
            Toggle("Display",Picture,"LARP_NO_SCREEN_GRADIENT","Screen gradient","The game's tinted, darker screen edges, strongest at night. Turn off for an even picture. The next start prepares the shaders again and takes longer.","1",""),
            Toggle("Display",Picture,"LARP_NO_SCREEN_OVERLAY","Screen overlay","The full-screen texture the game blends over the picture. The next start prepares the shaders again and takes longer.","1",""),
            Toggle("Display",Picture,"LARP_NO_DOF","Depth of field","The game's background blur. Off keeps everything in focus. The next start prepares the shaders again and takes longer.","1",""),
            Toggle("Display",Window,"LARP_BORDERLESS_TOPMOST","Keep the game above other windows","Stays in front of other programs' always-on-top windows while you play. Leave off to keep overlays visible.","","1",new[]{"0","off","false"},Yes),
            Toggle("Display",Window,"LARP_DPI_AWARE","Sharp picture on scaled displays","Stops Windows enlarging the game on a display set above 100%. Turn off if a mod's menu or the pointer sits in the wrong place.","0","",No,new[]{"1","on","true"}),
            Toggle("Display",Window,"LARP_NO_TEARING","Allow tearing","Needed for variable refresh rate (G-Sync, FreeSync). Turn off if a tear line shows in borderless mode.","1","",Yes,None),
            Toggle("Display",Window,"LARP_FRAME_PACING","Even frame pacing","Holds the game's frames to one steady rate, at some cost in average frame rate. For play without frame generation; leave it off with a frame generator.","","smooth",new[]{"cap"}),
            Toggle("Display",Window,"LARP_SKIP_INTRO","Skip the intro movie","Goes straight to the menu at start. No later movie is skipped.","","1",new[]{"0"}),
            Pick("Display",Window,"LARP_SKIP_BINK","Videos","Skipping the looping ones too leaves the menu backgrounds dark.",
                "|0","Play all","1","Skip logos and intros","all","Skip every video"),
            Pick("Display",Window,"LARP_PERF_OVERLAY","Performance panel at start","Frame rate and frame time on screen. F9 switches it in game.",
                "","As chosen in the F10 menu","off|0","Off","mini|small","Small","medium|1","Medium"),
            // ---- Performance --------------------------------------------------------------
            Toggle("Performance",Loading,"LARP_DSTORAGE_TURNOVER","Keep the texture store fresh","When the on-disk texture store is full, new textures replace the oldest, so it follows where you play.","0","",No,new[]{"1","on","true"}),
            Toggle("Performance",Loading,"LARP_D3D12_BACKGROUND","Keep driver shader work out of the way","Holds the graphics driver's own background shader work to one processor, using spare processors only while the card is the limit and processors are idle. Off leaves it free, as Windows does, which can cost frame rate in the first minutes.","1","",new[]{"on","true","yes"},new[]{"spare"}),
            Toggle("Performance",Loading,"LARP_VRAM_RESERVE_MB","Reserve video memory for the game","Asks Windows to keep the card's memory for the game while it is in front, so other programs press on it less.","0","",No,new[]{"auto"}),
            Toggle("Performance",Loading,"LARP_PRECISE_SLEEP","Precise short waits","Serves the game's 1 and 2 ms waits more exactly. Made no difference to frame rate when measured; turn off again if sound misbehaves.","","1",new[]{"0","off","false"},Yes),
            // New profiles start with "oldest" (Profile.AddedDefaults), the runtime itself with "fair".
            Pick("Performance",Loading,"LARP_DSTORAGE_ORDER","Order of reads from the drive","Oldest first is Liveleek's choice. Fair takes turns between the game's requests, as the runtime does by itself. Which one loads textures sooner is still being measured.",
                "|fair","Fair","oldest","Oldest first"),
            Pick("Performance",Loading,"LARP_INPUT_POLL_MS","Controller and key polling","How often input is read. Shorter reacts sooner and uses slightly more processor time.",
                "|2","Every 2 ms","1","Every 1 ms","4","Every 4 ms","8","Every 8 ms, as before 1.3.58"),
            Pick("Performance",Loading,"LARP_CRASH_DUMP","Crash dump","What is saved beside crashes.log when the game crashes.",
                "|small","Small, about 250 MB","full","Full, often over 10 GB","0|off|none","None"),
            // ---- Controls -----------------------------------------------------------------
            // Unset and "auto" are not the same here: when nothing is set, the runtime takes what
            // was last chosen in its F10 menu (run.rs, menu_choices).
            Pick("Controls",Input,"LARP_CONTROLS","Input","Automatic uses mouse and keyboard until a gamepad is used. Any choice made here also fixes it in the F10 menu.",
                "","As chosen in the F10 menu","auto","Automatic","mnk","Mouse and keyboard","pad","Gamepad"),
            Pick("Controls",Input,"LARP_PROMPTS","Button prompts","Which button pictures the game shows. Automatic follows the device last used.",
                "","As chosen in the F10 menu","auto","Automatic","xbox","Xbox","playstation","PlayStation","keys","Keyboard keys"),
            Toggle("Controls",Input,"LARP_MOUSE_CAMERA","Direct mouse camera","Moves the camera one to one with the mouse. Off imitates the right stick, with its dead zone and smoothing.","stick","",new[]{"0","off","false","no","emulated"},new[]{"direct","1","native"}),
            Pick("Controls",Input,"LARP_DS_TRIGGERS","DualSense adaptive triggers","Automatic leaves it to the in-game F10 menu.",
                "","Automatic","1|on","On","0|off","Off"),
            Pick("Controls",Input,"LARP_DS_HAPTICS","DualSense haptics","Needs the controller on USB. Automatic leaves it to the in-game F10 menu.",
                "","Automatic","1|on","On","0|off","Off"),
            Pick("Controls",Input,"LARP_DS_TRIGGER_STRENGTH","DualSense trigger strength","Automatic leaves it to the in-game F10 menu.",
                "","Automatic","strong","Strong","medium","Medium","weak","Weak","off","Off"),
            Pick("Controls",Input,"LARP_DS_TOUCHPAD","PlayStation touchpad","Map gestures and D-pad swipes on the touchpad.",
                "|1|on|auto","Map gestures and swipes","map","Map gestures only","split","Swipes, and the right half as Menu","0|off","Off"),
        };

        /// Which choice a profile's value is; -1 for a value no choice here stands for (a number
        /// for the mip bias, say), which the page then shows as it is and leaves alone.
        internal int Read(Profile profile) { return Read(Raw(profile)); }
        internal int Read(string value) {
            value=(value ?? "").Trim();
            for(int i=0;i<Values.Length;i++) {
                if(String.Equals(Values[i],value,StringComparison.OrdinalIgnoreCase)) return i;
                if(Same[i].Any(x=>String.Equals(x,value,StringComparison.OrdinalIgnoreCase))) return i;
            }
            return -1;
        }
        internal void Write(Profile profile,int choice) {
            if(choice<0 || choice>=Values.Length) throw new ArgumentOutOfRangeException("choice");
            if(Values[choice].Length==0) profile.Advanced.Remove(Key); else profile.Advanced[Key]=Values[choice];
        }
        internal string Raw(Profile profile) {
            string value;
            return profile.Advanced.TryGetValue(Key,out value) ? value : "";
        }
    }

    internal sealed partial class Launcher {
        /// The cards of quick settings for one Settings tab, one card for each of their groups.
        IEnumerable<Control> QuickCards(string tab) {
            foreach(var group in Quick.All.Where(q=>q.Tab==tab).GroupBy(q=>q.Card)) {
                var rows=Rows(); Columns(rows); rows.AccessibleName=group.Key;
                foreach(var quick in group) QuickRow(rows,quick);
                yield return rows;
            }
        }
        void QuickRow(TableLayoutPanel rows,Quick quick) {
            Control input=null, caption=null;
            // A launch setting that already decides the variable wins in Install.StartInfo.
            bool managed=install.Managed(quick.Key);
            // With nothing in the profile, a variable set in Windows itself reaches the game
            // (Install.StartInfo passes it on): shown, and left to Advanced to override, because
            // most defaults here are "not set" and would only bring Windows' value back.
            string outside=managed || profile.Advanced.ContainsKey(quick.Key) ? null : Environment.GetEnvironmentVariable(quick.Key);
            if(String.IsNullOrWhiteSpace(outside)) outside=null;
            string raw=outside ?? quick.Raw(profile);
            int now=quick.Read(raw);
            Func<string,string> decides=value=>"Windows sets "+quick.Key+" to "+value+" for every program, and that decides this. Give the variable a value on Advanced to use another.";
            // The profile stopped naming it just now and Windows names it: the row says so at once,
            // as it does when the page is opened. It would show the default the game does not get.
            bool following=false;
            Action follow=()=> {
                string set=profile.Advanced.ContainsKey(quick.Key) ? null : Environment.GetEnvironmentVariable(quick.Key);
                if(managed || String.IsNullOrWhiteSpace(set)) return;
                int is_=quick.Read(set);
                following=true;
                try {
                    if(input is DarkCheck check) { check.Checked=is_==1; check.Text=check.Checked ? "Enabled" : "Disabled"; }
                    else if(input is ComboBox list) {
                        string shown=is_<0 ? "Custom: "+set : (quick.Switch ? new[]{"Off","On"} : quick.Names)[is_];
                        if(!list.Items.Contains(shown)) list.Items.Add(shown);
                        list.SelectedItem=shown;
                    }
                } finally { following=false; }
                input.Enabled=false; caption.AccessibleDescription=decides(set);
            };
            if(quick.Switch && now>=0) {
                var box=new DarkCheck { Text=now==1?"Enabled":"Disabled", AccessibleName=quick.Label, Checked=now==1, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
                box.CheckedChanged+=(s,e)=>{ if(!following) Apply(()=>{ box.Text=box.Checked?"Enabled":"Disabled"; quick.Write(profile,box.Checked?1:0); Save(); follow(); }); };
                input=box;
            } else {
                // A switch whose variable holds something else (a number of megabytes, say) is
                // shown as a choice, so that value is seen and kept until another is chosen.
                var names=(quick.Switch ? new[]{"Off","On"} : quick.Names).ToList();
                string custom=now<0 ? "Custom: "+raw : null;
                var box=Choice(custom ?? names[now],names,v=>{
                    int index=names.IndexOf(v);
                    if(index>=0) quick.Write(profile,index); else if(v==custom) profile.Advanced[quick.Key]=raw;
                    follow();
                });
                box.AccessibleName=quick.Label;
                input=box;
            }
            input.Enabled=!managed && outside==null;
            Row(rows,quick.Label,input);
            // The sentence under the name (the web page shows it; WebBridge.DescribeWeb).
            caption=rows.GetControlFromPosition(0,rows.RowCount-1);
            caption.AccessibleDescription=managed ? "Set by a launch setting." : outside!=null ? decides(outside) : quick.Hint;
        }
        /// The gamertag the runtime gives the title (1.3.58): the name the game's start screen
        /// shows for the signed-in player, "Player" when the variable is not set. Saves are filed
        /// under the user's number, not this name (larp-hle xgamesave.rs), so it can be changed.
        internal const string NameKey="LARP_GAMERTAG";
        static readonly System.Text.RegularExpressions.Regex PlayerName=new System.Text.RegularExpressions.Regex(@"^[A-Za-z][A-Za-z0-9 _-]{0,14}$");
        /// "" for no name of one's own. Throws on a name the title's font or an Xbox gamertag would not allow.
        internal static string CleanPlayerName(string text) {
            string name=System.Text.RegularExpressions.Regex.Replace((text ?? "").Trim(),@"\s+"," ");
            if(name.Length==0) return "";
            if(!PlayerName.IsMatch(name)) throw new ArgumentException("A player name is 1 to 15 letters, digits, spaces, - or _, and starts with a letter.");
            return name;
        }
        /// The name as the game and the mods get it; null for none and for one the game refuses,
        /// which can stand in a profile from Advanced or an edit by hand.
        internal static string UsableName(string text) {
            try { string name=CleanPlayerName(text); return name.Length==0 ? null : name; } catch(ArgumentException) { return null; }
        }
        internal static string UsableName(Profile profile) { string name; return profile.Advanced.TryGetValue(NameKey,out name) ? UsableName(name) : null; }
        /// Said when the name is cleared or no longer given: what the mods' own files hold stays.
        string NamesStill() {
            var held=Mods.Store.NamesHeld(Mods.Active);
            return held.Count==0 ? "" : " "+String.Join(" and ",held)+(held.Count==1 ? " has a name in its own settings file, which stays: change it on the mod's page." : " have a name in their own settings files, which stays: change it on each mod's page.");
        }
        static readonly object runtimeGate=new object();
        static string runtimeSeen; static bool runtimeReads;
        /// Whether the runtime of this install reads the player's name: the variable's name stands
        /// in larp.exe as text when its code asks for it. Null without a runtime. The launcher and
        /// the runtime are made apart, so the launcher looks instead of assuming; a name set with
        /// an older runtime still reaches the multiplayer mods. About 30 ms for a file of 26 MB,
        /// once for each version of it.
        internal static bool? RuntimeReadsName(Install install) {
            try {
                var file=new FileInfo(install.Runtime);
                if(!file.Exists) return null;
                string now=file.FullName+"|"+file.Length+"|"+file.LastWriteTimeUtc.Ticks;
                lock(runtimeGate) {
                    if(runtimeSeen!=now) {
                        runtimeReads=File.ReadAllBytes(file.FullName).AsSpan().IndexOf(System.Text.Encoding.ASCII.GetBytes(NameKey))>=0;
                        runtimeSeen=now;
                    }
                    return runtimeReads;
                }
            } catch(IOException) { return null; } catch(UnauthorizedAccessException) { return null; }
        }
        void PlayerNameRow(TableLayoutPanel rows) {
            // Shown only with a runtime whose catalog lists the variable.
            if(!install.EnvFields.Any(f=>f.Key==NameKey)) return;
            string now;
            profile.Advanced.TryGetValue(NameKey,out now);
            bool inGame=RuntimeReadsName(install)!=false;
            var box=Input(now);
            box.AccessibleName="Player name"; box.MaxLength=15; box.PlaceholderText="Player";
            // The line under the field (WebBridge.DescribeWeb): why what stands in it is not in use.
            if(!String.IsNullOrWhiteSpace(now) && UsableName(now)==null) box.AccessibleDescription="The game cannot use this name, so it shows Player. A player name is 1 to 15 letters, digits, spaces, - or _, and starts with a letter.";
            string windows=UsableName(Environment.GetEnvironmentVariable(NameKey));
            EventHandler save=(s,e)=>Apply(()=>{
                string name;
                try { name=CleanPlayerName(box.Text); box.AccessibleDescription=null; }
                catch(ArgumentException error) { box.AccessibleDescription="Not saved. "+error.Message; throw; }
                string before;
                profile.Advanced.TryGetValue(NameKey,out before);
                if(name==(before ?? "")) return;
                if(name.Length==0) profile.Advanced.Remove(NameKey); else profile.Advanced[NameKey]=name;
                Save();
                message.Text=name.Length==0 ? (windows==null ? "Saved. The game shows Player." : "Saved. The game shows "+windows+", the name Windows sets in "+NameKey+".")+NamesStill() : !inGame ? "Saved. Multiplayer mods get it at the next start." : "Saved. The game shows "+name+".";
            });
            // The page sends a field when it is left or Enter is pressed; the old window saves on leaving it.
            if(webBackend) box.TextChanged+=save; else box.Leave+=save;
            Row(rows,"Player name",box);
            Hint(rows,inGame ? "The name the game shows for the signed-in player. Leave it empty for "+(windows ?? "Player")+". Your saves do not depend on it."
                : "The name multiplayer mods show other players. The installed runtime does not take a name for the game itself, which keeps showing Player.");
            var mods=new DarkCheck { Text=profile.NameInMods?"Enabled":"Disabled", AccessibleName="Use the name in multiplayer mods", Checked=profile.NameInMods, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            mods.CheckedChanged+=(s,e)=>Apply(()=>{ mods.Text=mods.Checked?"Enabled":"Disabled"; profile.NameInMods=mods.Checked; Save(); if(!mods.Checked) message.Text="Saved."+NamesStill(); });
            Row(rows,"Use the name in multiplayer mods",mods);
            Hint(rows,"Gives your player name to the mods of your profile that show one to other players, each time the game starts. A mod's own page under Mods says how it gets it.");
        }
        /// Cards one under another in a scrolling page, as LaunchSettings lays its own out.
        static Control Cards(IEnumerable<Control> tables) {
            var scroll=new Panel { AutoScroll=true, Dock=DockStyle.Fill, BackColor=Theme.Base };
            var groups=new TableLayoutPanel { ColumnCount=1, Dock=DockStyle.Top, AutoSize=true, AutoSizeMode=AutoSizeMode.GrowAndShrink };
            groups.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,100));
            foreach(var rows in tables) {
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
