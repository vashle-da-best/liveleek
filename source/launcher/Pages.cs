using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Windows.Forms;

namespace Liveleek {
    internal sealed partial class Launcher {
        Control Catalog(bool advanced) {
            var entries=advanced ? install.EnvFields : install.GameFields;
            var layout=new TableLayoutPanel { Dock=DockStyle.Fill, ColumnCount=2, RowCount=2 };
            layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,42));
            layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,58));
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute,37));
            layout.RowStyles.Add(new RowStyle(SizeType.Percent,100));
            var search=Input(""); search.BorderStyle=BorderStyle.None;
            var hint=Label("Filter by name or description",9,false,Theme.Muted); hint.Dock=DockStyle.Fill; hint.TextAlign=ContentAlignment.MiddleLeft;
            layout.Controls.Add(new InputFrame(search) { Dock=DockStyle.Fill, BackColor=Theme.Base },0,0); layout.Controls.Add(hint,1,0);
            var list=new DarkList { Dock=DockStyle.Fill };
            var detail=new Panel { Dock=DockStyle.Fill, Padding=new Padding(13), BackColor=Theme.Card, AutoScroll=true };
            layout.Controls.Add(list,0,1); layout.Controls.Add(detail,1,1);
            var filtered=new List<Field>(); Action fits=null;
            Action fill=()=>{
                string find=search.Text.Trim();
                filtered=entries.Where(x=>(x.Label+" "+x.Key+" "+x.Description).IndexOf(find,StringComparison.OrdinalIgnoreCase)>=0).ToList();
                // Settings of other pages, only while something is looked for.
                int own=filtered.Count; filtered.InsertRange(0,Elsewhere.Where(x=>FitsElsewhere(x,find)));
                list.Items.Clear();
                list.Items.AddRange(filtered.Select(x=>(advanced && !Elsewhere.Contains(x) ? x.Key : x.Label+"  ·  "+x.Group)).Cast<object>().ToArray());
                // They stand on top, but the first of this list's own is the one shown.
                if(list.Items.Count>0) list.SelectedIndex=own>0 ? filtered.Count-own : 0;
            };
            list.SelectedIndexChanged+=(s,e)=>Apply(()=>{
                while(detail.Controls.Count>0) detail.Controls[0].Dispose();
                if(list.SelectedIndex<0) return;
                Field field=filtered[list.SelectedIndex];
                var heading=Label(field.Label,14,true); heading.Dock=DockStyle.Top; heading.Height=44;
                var desc=Label(field.Description,10,false,Theme.Muted); desc.Dock=DockStyle.Top; desc.Height=112;
                if(Elsewhere.Contains(field)) {
                    var go=Buttons(Action("Open "+field.Group,()=>ShowPage(field.Group),true)); go.Dock=DockStyle.Top; go.Height=54;
                    detail.Controls.Add(go); detail.Controls.Add(desc); detail.Controls.Add(heading);
                    return;
                }
                var box=new DarkCombo { Dock=DockStyle.Top, BackColor=Theme.Input, ForeColor=Theme.Text, FlatStyle=FlatStyle.Flat };
                if(!advanced) box.DropDownStyle=ComboBoxStyle.DropDownList;
                box.Items.AddRange(field.Choices.Cast<object>().ToArray());
                string current;
                var values=advanced ? profile.Advanced : Install.ReadIni(install.SettingsFile(profile));
                values.TryGetValue(field.Key,out current);
                if(!advanced) box.Items.Insert(0,"default");
                if(!advanced && current==null) current="default";
                if(!advanced && current!=null && !box.Items.Contains(current)) box.Items.Add(current);
                if(current!=null) { box.SelectedItem=current; if(advanced) box.Text=current; }
                bool managed=install.Managed(advanced ? field.Key : field.Env) || (!advanced && profile.Advanced.ContainsKey(field.Env));
                box.Enabled=!managed;
                var apply=Action("Apply",()=>Apply(()=>{
                    if(!advanced && box.SelectedIndex<0) throw new InvalidOperationException("Choose a value first.");
                    if(advanced) {
                        install.RefuseVariable(profile,field.Key,box.Text);
                        if(String.IsNullOrWhiteSpace(box.Text)) profile.Advanced.Remove(field.Key);
                        else profile.Advanced[field.Key]=box.Text.Trim();
                        Save();
                    } else {
                        if(install.GameExe(profile).Length==0) throw new InvalidOperationException("Choose the game folder in Game files first.");
                        if(Running) throw new InvalidOperationException("Close the game before changing its saved settings.");
                        Install.RefuseSetting(profile,field.Key,box.Text);
                        Install.UpdateIni(install.SettingsFile(profile),new Dictionary<Field,string>{{field,box.Text}});
                    }
                    message.Text="Saved";
                }),true);
                apply.Enabled=!managed;
                var footer=Buttons(apply); footer.Dock=DockStyle.Top; footer.Height=54;
                var note=Label(managed ? "Controlled by a launch setting or runtime override." : advanced ? "Blank clears the override." : "Changes take effect on the next launch.",9,false,Theme.Muted);
                note.Dock=DockStyle.Top; note.Height=37;
                fits=()=>desc.Height=Px(14)+TextRenderer.MeasureText(desc.Text,desc.Font,new Size(Math.Max(60,detail.ClientSize.Width-detail.Padding.Horizontal-Px(8)),Int32.MaxValue),TextFormatFlags.WordBreak|TextFormatFlags.NoPrefix).Height;
                detail.Controls.Add(footer); detail.Controls.Add(note); detail.Controls.Add(box); detail.Controls.Add(desc); detail.Controls.Add(heading);
                foreach(Control part in detail.Controls) FitNow(part);
                fits();   // all of the description, however long
            });
            detail.SizeChanged+=(s,e)=>fits?.Invoke();
            search.TextChanged+=(s,e)=>{
                fill();
                if(filtered.Count>0) return;
                // The setting found before, and its Apply, are not what was looked for.
                fits=null; while(detail.Controls.Count>0) detail.Controls[0].Dispose();
                var none=Label("No setting has that in its name or description.",10,false,Theme.Muted); none.Dock=DockStyle.Top; none.Height=60; detail.Controls.Add(none); FitNow(none);
            };
            fill();
            return layout;
        }
        Control ControlsEditor() {
            var layout=new TableLayoutPanel { Dock=DockStyle.Fill, ColumnCount=1, RowCount=3 };
            layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,100));   // else as wide as the editor was, and cut off
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute,34)); layout.RowStyles.Add(new RowStyle(SizeType.Percent,100)); layout.RowStyles.Add(new RowStyle(SizeType.Absolute,49));
            var label=Label("Edit the controls INI to customise key bindings and mouse options.",10,false,Theme.Muted);
            label.Dock=DockStyle.Fill; layout.Controls.Add(label,0,0);
            string path=install.ControlFile(profile);
            string example=Path.Combine(install.Root,"controls.example.ini");
            string template=File.Exists(example) ? File.ReadAllText(example) : "";
            var editor=Input(File.Exists(path) ? File.ReadAllText(path) : template,true);
            editor.Dock=DockStyle.Fill; editor.AcceptsReturn=true; editor.ScrollBars=ScrollBars.Both; editor.WordWrap=false;
            editor.Font=new Font("Consolas",10);
            // Tab goes on to Save. Up to 1.3.57 it was typed, over the whole text, which is selected when a
            // box is entered by keyboard unless a place in it was set.
            editor.Select(0,0);
            // What the file holds (or would start from): the page asks before other text is lost (DescribeWeb).
            editor.Tag=editor.Text;
            layout.Controls.Add(editor,0,1);
            layout.Controls.Add(Buttons(Action("Save controls",()=>Apply(()=>{ Install.Write(path,editor.Text); editor.Tag=editor.Text; message.Text="Saved"; }),true),
                Action("Load template",()=>editor.Text=template)),0,2);
            return layout;
        }
        Control Files() {
            var t=Rows(); Columns(t);
            PathRow(t,"Game folder",profile.Game,v=>profile.Game=v);
            PathRow(t,"Shader cache",profile.Cache,v=>profile.Cache=v);
            PathRow(t,"Pipeline cache",profile.Pipelines,v=>profile.Pipelines=v);
            // Another folder is a new own one. Saving the one that is there already changes nothing: with
            // another build's in use, that would make its folder the one copies go to.
            filesData=profile.Data;
            PathRow(t,"Saves and settings",profile.Data,v=>{
                if(v.Length>0 && install.AmongRuns(install.Full(v))) throw new InvalidOperationException(Install.InRuns);
                string before=install.Data(profile), own=profile.DataBeforeUse; profile.Data=filesData=v;
                profile.DataBeforeUse=SaveSearch.Same(before.TrimEnd('\\','/'),install.Data(profile).TrimEnd('\\','/')) ? own : null;
            });
            if(!webBackend) SavesRow(t);
            PathRow(t,"Logs",profile.Logs,v=>profile.Logs=v);
            PathRow(t,"Temporary files",profile.Temp,v=>profile.Temp=v);
            PathRow(t,"NVIDIA DLLs",profile.Dlss,v=>profile.Dlss=v);
            PathRow(t,"AMD FSR DLLs",profile.Fsr,v=>profile.Fsr=v);
            PathRow(t,"Controls INI",profile.Controls,v=>profile.Controls=v,true);
            DefenderRow(t);
            return Page("Game files","Relative paths follow Liveleek when you move it. A blank pipeline path follows the shader cache.",Scrolling(t));
        }
        /// What to do about Windows Defender taking Liveleek's own files: said here because the way is in
        /// Windows Security, which the launcher neither opens nor changes. The long form is in
        /// docs/liveleek-launcher.md, "If Windows Defender removes Liveleek".
        internal const string DefenderAdvice="Liveleek is not signed, so Windows Defender can remove its files after an update. To prevent that, open Windows Security > Virus & threat protection > Manage settings > Add or remove exclusions, and add this Liveleek folder only. Defender then no longer checks the mods in it either. To get a file back, use Protection history > Restore.";
        void DefenderRow(TableLayoutPanel t) {
            WideRow(t,"Windows Defender",Label(DefenderAdvice,9.25f,false,Theme.Muted),
                Action("Copy folder",()=>Apply(()=>{ CrashClipboard(install.Root); message.Text="Liveleek folder copied"; })));
        }
        /// The data folder the box on Game files shows (SavesChanged).
        string filesData;
        void PathRow(TableLayoutPanel t,string label,string current,Action<string> change,bool file=false) {
            var box=Input(current);
            Action<string> write=v=>{
                // What could not be saved is not used either: the next start would make new folders there.
                // (Not when another window's settings were just taken in: those are the ones to use.)
                string data=profile.Data, own=profile.DataBeforeUse; bool notYet=profile.DataNotYet;
                change(v);
                try { Save(); } catch(Exception e) when(e.Message!=Install.ChangedElsewhere) { change(current); profile.Data=data; profile.DataBeforeUse=own; profile.DataNotYet=notYet; throw; }
                current=box.Text=v; message.Text="Saved";
            };
            Row(t,label,box,Buttons(Action("Save",()=>Apply(()=>write(box.Text.Trim()))),
                Action("Browse…",()=>Apply(()=>{
                    string path=install.Full(box.Text);
                    if(file) {
                        using(var dialog=new OpenFileDialog { Filter="INI files (*.ini)|*.ini", InitialDirectory=install.Root }) {
                            if(dialog.ShowDialog(DialogOwner)==DialogResult.OK) write(install.Relative(dialog.FileName));
                        }
                    } else {
                        using(var dialog=new FolderBrowserDialog { Description=label, SelectedPath=Directory.Exists(path)?path:install.Root }) {
                            if(dialog.ShowDialog(DialogOwner)==DialogResult.OK) write(install.Relative(dialog.SelectedPath));
                        }
                    }
                }))));
            var pair=t.GetControlFromPosition(2,t.RowCount-1); pair.MinimumSize=new Size(190,49);
            foreach(Control button in pair.Controls) button.MinimumSize=new Size(86,36);   // the path has little room as it is
            box.KeyDown+=(s,e)=>{ if(e.KeyCode==Keys.Enter) { e.SuppressKeyPress=true; Apply(()=>write(box.Text.Trim())); } };
        }
        Control Activity() {
            var layout=new TableLayoutPanel { Dock=DockStyle.Fill, ColumnCount=1, RowCount=2 };
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute,52)); layout.RowStyles.Add(new RowStyle(SizeType.Percent,100));
            logView=Input(activityText ?? "Launch output will appear here.",true); logView.Dock=DockStyle.Fill;
            logView.ReadOnly=true; logView.ScrollBars=ScrollBars.Both; logView.WordWrap=false; logView.Font=new Font("Consolas",9);
            layout.Controls.Add(Buttons(Action("Open logs",()=>Apply(()=>{
                string path=install.Logs(profile); Directory.CreateDirectory(path); Process.Start("explorer.exe",Install.Quote(path));
            })),Action("Refresh log",RefreshLog)),0,0);
            layout.Controls.Add(logView,0,1);
            RefreshLog();
            return Page("Activity","Game launch output and runtime logs.",layout);
        }
        void RefreshLog() {
            Apply(()=>{
                if(logView==null) return;
                string path=logFile;
                if(path==null && Directory.Exists(install.Logs(profile))) {
                    var file=new DirectoryInfo(install.Logs(profile)).EnumerateFiles("liveleek-*.log").OrderByDescending(x=>x.LastWriteTimeUtc).FirstOrDefault();
                    if(file!=null) path=file.FullName;
                }
                if(path==null || !File.Exists(path)) return;
                using(var stream=new FileStream(path,FileMode.Open,FileAccess.Read,FileShare.ReadWrite))
                using(var reader=new StreamReader(stream)) {
                    stream.Position=Math.Max(0,stream.Length-24000);
                    bool cut=stream.Position>0;
                    // Without the console's colour codes, and without the half line the last part begins in.
                    var lines=reader.ReadToEnd().Split('\n').Skip(cut ? 1 : 0).Select(CrashScan.Plain);
                    logView.Text=String.Join("\r\n",lines);
                }
                logView.SelectionStart=logView.TextLength; logView.ScrollToCaret();
            });
        }
        /// The tab whose settings fix a readiness check's `failure` (Install.Check's messages).
        static string FixingTab(string failure) {
            if(String.IsNullOrEmpty(failure)) return null;
            if(failure.Contains("in Game files") || failure.Contains("in Files") || failure.Contains("game folder") || failure.Contains("this folder") || failure.Contains("cache")) return "Files";
            if(failure.Contains("budget") || failure.Contains("Series") || failure.Contains("resolution") || failure.Contains("upscaler")) return "Settings";
            return null;
        }
        void UpdateStatus() {
            notes?.Invoke();
            if(status==null) return;
            string failure;
            try { failure=install.Check(profile); } catch(Exception error) { failure=error.Message; }
            status.Text=Running ? "Game running" : failure==null ? "Ready to play" : "Setup needed";
            status.ForeColor=failure==null || Running ? Theme.Text : Theme.Violet;
            if(statusReason!=null) {
                string tab=failure==null || Running ? null : FixingTab(failure); statusReason.TabStop=tab!=null;
                statusReason.Text=Running ? "Session active" : failure==null ? install.ReadyLine(profile) : failure+(tab!=null ? "  →" : "");
            }
            play.Enabled=failure==null && !Running;
            consoleValue.Text=ConsoleName(profile.Console);
            resolutionValue.Text=profile.Resolution=="Profile default" ? profile.Resolution : install.Output(profile).Replace("x"," × ");
            renderingValue.Text=Install.RenderingLine(profile);
            pacingValue.Text=Install.RateLine(profile);
        }
    }
}
