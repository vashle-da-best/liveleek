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
            var search=Input(""); search.Dock=DockStyle.Fill;
            var hint=Label("Filter by name or description",9,false,Theme.Muted); hint.Dock=DockStyle.Fill;
            layout.Controls.Add(search,0,0); layout.Controls.Add(hint,1,0);
            var list=new ListBox { Dock=DockStyle.Fill, BackColor=Theme.Card, ForeColor=Theme.Text, IntegralHeight=false, BorderStyle=BorderStyle.FixedSingle };
            var detail=new Panel { Dock=DockStyle.Fill, Padding=new Padding(13), BackColor=Theme.Card, AutoScroll=true };
            layout.Controls.Add(list,0,1); layout.Controls.Add(detail,1,1);
            var filtered=new List<Field>();
            Action fill=()=>{
                string find=search.Text.Trim();
                filtered=entries.Where(x=>(x.Label+" "+x.Key+" "+x.Description).IndexOf(find,StringComparison.OrdinalIgnoreCase)>=0).ToList();
                list.Items.Clear();
                list.Items.AddRange(filtered.Select(x=>(advanced ? x.Key : x.Label+"  ·  "+x.Group)).Cast<object>().ToArray());
                if(list.Items.Count>0) list.SelectedIndex=0;
            };
            list.SelectedIndexChanged+=(s,e)=>Apply(()=>{
                while(detail.Controls.Count>0) detail.Controls[0].Dispose();
                if(list.SelectedIndex<0) return;
                Field field=filtered[list.SelectedIndex];
                var heading=Label(field.Label,14,true); heading.Dock=DockStyle.Top; heading.Height=44;
                var desc=Label(field.Description,10,false,Theme.Muted); desc.Dock=DockStyle.Top; desc.Height=112;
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
                        if(String.IsNullOrWhiteSpace(box.Text)) profile.Advanced.Remove(field.Key);
                        else profile.Advanced[field.Key]=box.Text.Trim();
                        Save();
                    } else {
                        if(install.GameExe(profile).Length==0) throw new InvalidOperationException("Choose the game folder in Files first.");
                        if(Running) throw new InvalidOperationException("Close the game before changing its saved settings.");
                        Install.UpdateIni(install.SettingsFile(profile),new Dictionary<Field,string>{{field,box.Text}});
                    }
                    message.Text="Saved";
                }),true);
                apply.Enabled=!managed;
                var footer=Buttons(apply); footer.Dock=DockStyle.Top; footer.Height=54;
                var note=Label(managed ? "Controlled by a launch setting or runtime override." : advanced ? "Blank clears the override." : "Changes take effect on the next launch.",9,false,Theme.Muted);
                note.Dock=DockStyle.Top; note.Height=37;
                detail.Controls.Add(footer); detail.Controls.Add(note); detail.Controls.Add(box); detail.Controls.Add(desc); detail.Controls.Add(heading);
            });
            search.TextChanged+=(s,e)=>fill();
            fill();
            return layout;
        }
        Control ControlsEditor() {
            var layout=new TableLayoutPanel { Dock=DockStyle.Fill, ColumnCount=1, RowCount=3 };
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute,34)); layout.RowStyles.Add(new RowStyle(SizeType.Percent,100)); layout.RowStyles.Add(new RowStyle(SizeType.Absolute,49));
            var label=Label("Edit the controls INI to customise key bindings and mouse options.",10,false,Theme.Muted);
            label.Dock=DockStyle.Fill; layout.Controls.Add(label,0,0);
            string path=install.ControlFile(profile);
            string example=Path.Combine(install.Root,"controls.example.ini");
            string template=File.Exists(example) ? File.ReadAllText(example) : "";
            var editor=Input(File.Exists(path) ? File.ReadAllText(path) : template,true);
            editor.Dock=DockStyle.Fill; editor.AcceptsReturn=true; editor.AcceptsTab=true; editor.ScrollBars=ScrollBars.Both; editor.WordWrap=false;
            editor.Font=new Font("Consolas",10);
            layout.Controls.Add(editor,0,1);
            layout.Controls.Add(Buttons(Action("Save controls",()=>Apply(()=>Install.Write(path,editor.Text)),true),
                Action("Load template",()=>editor.Text=template)),0,2);
            return layout;
        }
        Control Files() {
            var t=Rows(); Columns(t);
            PathRow(t,"Game folder",profile.Game,v=>profile.Game=v);
            PathRow(t,"Shader cache",profile.Cache,v=>profile.Cache=v);
            PathRow(t,"Pipeline cache",profile.Pipelines,v=>profile.Pipelines=v);
            PathRow(t,"Saves and settings",profile.Data,v=>profile.Data=v);
            PathRow(t,"Logs",profile.Logs,v=>profile.Logs=v);
            PathRow(t,"Temporary files",profile.Temp,v=>profile.Temp=v);
            PathRow(t,"NVIDIA DLLs",profile.Dlss,v=>profile.Dlss=v);
            PathRow(t,"AMD FSR DLLs",profile.Fsr,v=>profile.Fsr=v);
            PathRow(t,"Controls INI",profile.Controls,v=>profile.Controls=v,true);
            return Page("Game files","Relative paths follow Liveleek when you move it. A blank pipeline path follows the shader cache.",Scrolling(t));
        }
        void PathRow(TableLayoutPanel t,string label,string current,Action<string> change,bool file=false) {
            var box=Input(current);
            Action<string> write=v=>{ change(v); Save(); box.Text=v; message.Text="Saved"; };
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
            t.GetControlFromPosition(2,t.RowCount-1).MinimumSize=new Size(232,49);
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
                    logView.Text=reader.ReadToEnd();
                }
                logView.SelectionStart=logView.TextLength; logView.ScrollToCaret();
            });
        }
        /// The tab whose settings fix a readiness check's `failure` (Install.Check's messages).
        static string FixingTab(string failure) {
            if(String.IsNullOrEmpty(failure)) return null;
            if(failure.Contains("in Files") || failure.Contains("game folder") || failure.Contains("this folder") || failure.Contains("cache")) return "Files";
            if(failure.Contains("budget") || failure.Contains("Series") || failure.Contains("Pacing") || failure.Contains("Frame-rate") || failure.Contains("resolution") || failure.Contains("upscaler")) return "Settings";
            return null;
        }
        void UpdateStatus() {
            if(status==null) return;
            string failure;
            try { failure=install.Check(profile); } catch(Exception error) { failure=error.Message; }
            status.Text=Running ? "Game running" : failure==null ? "Ready to play" : "Setup needed";
            status.ForeColor=failure==null || Running ? Theme.Text : Theme.Violet;
            if(statusReason!=null) {
                string tab=failure==null || Running ? null : FixingTab(failure);
                statusReason.Text=Running ? "Session active" : failure==null ? "Game files checked" : failure+(tab!=null ? "  →" : "");
            }
            play.Enabled=failure==null && !Running;
            consoleValue.Text=ConsoleName(profile.Console);
            resolutionValue.Text=profile.Resolution=="Profile default" ? profile.Resolution : install.Output(profile).Replace("x"," × ");
            renderingValue.Text=(profile.Upscaler ?? "off").ToUpperInvariant()+
                " / "+(profile.FrameGen=="off" ? "Off" : profile.FrameGen);
            int limit;
            pacingValue.Text=Int32.TryParse(profile.MaxFps,out limit) ? limit+" fps"
                : profile.Refresh=="Automatic" ? (profile.TitleCap=="Title default" ? profile.TitleCap : profile.TitleCap+" FPS") : profile.Refresh+" Hz";
        }
    }
}
