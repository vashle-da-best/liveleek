using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Liveleek;
using Microsoft.Win32;

namespace Liveleek {
    /// The launcher's JsonCodec for .NET Framework: PackageUpdate reads its manifest with it.
    internal sealed class JsonCodec {
        public T Deserialize<T>(string value) {
            return new JavaScriptSerializer { MaxJsonLength=int.MaxValue }.Deserialize<T>(value);
        }
    }
}

namespace LiveleekHotfix {
    internal static class Program {
        internal static readonly string Version=Resource("Update.sha256").Split('-').Last(part=>part.EndsWith(".bunny",StringComparison.Ordinal));

        [STAThread]
        static int Main(string[] args) {
            // --apply <folder> <report>: no window, for the release checks.
            if(args.Length==3 && args[0]=="--apply") {
                try { File.WriteAllText(args[2],PackageUpdate.Summary(Apply(args[1],s=>{}))); return 0; }
                catch(Exception e) { File.WriteAllText(args[2],e.Message); return 1; }
            }
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            if(args.Length==2 && args[0]=="--preview") {
                using(var window=new Window()) window.Preview(args[1]);
                return 0;
            }
            Application.Run(new Window());
            return 0;
        }

        static string Resource(string name) {
            using(var reader=new StreamReader(Assembly.GetExecutingAssembly().GetManifestResourceStream(name))) return reader.ReadToEnd().Trim();
        }

        internal static bool IsInstall(string folder) {
            try { return !String.IsNullOrWhiteSpace(folder) && File.Exists(Path.Combine(folder,"Liveleek.exe")) && Directory.Exists(Path.Combine(folder,"bin")); }
            catch(ArgumentException) { return false; }
        }

        /// The version on the first line of an install's BUILD.txt ("Liveleek 1.3.43.bunny").
        internal static string Installed(string folder) {
            try { return (File.ReadLines(Path.Combine(folder,"BUILD.txt")).FirstOrDefault()??"").Replace("Liveleek","").Trim(); }
            catch(IOException) { return ""; } catch(UnauthorizedAccessException) { return ""; }
        }

        static int[] Numbers(string version) {
            var numbers=new List<int>();
            foreach(string part in version.Split('.')) { int n; if(!Int32.TryParse(part,out n)) break; numbers.Add(n); }
            return numbers.ToArray();
        }
        internal static bool Newer(string a,string b) {
            int[] x=Numbers(a), y=Numbers(b);
            for(int i=0;i<Math.Max(x.Length,y.Length);i++) {
                int p=i<x.Length?x[i]:0, q=i<y.Length?y[i]:0;
                if(p!=q) return p>q;
            }
            return false;
        }

        /// The installed copy to offer: the one this file was put in, the one that is open, then
        /// the one Setup noted.
        internal static string Find() {
            string here=AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\');
            if(IsInstall(here)) return here;
            foreach(var p in Process.GetProcessesByName("Liveleek"))
                using(p)
                    try { string folder=Path.GetDirectoryName(p.MainModule.FileName); if(IsInstall(folder)) return folder; }
                    catch(System.ComponentModel.Win32Exception) { } catch(InvalidOperationException) { }
            using(var key=Registry.CurrentUser.OpenSubKey(@"Software\Liveleek")) {
                string noted=key==null ? null : key.GetValue("InstallDir") as string;
                return IsInstall(noted) ? noted : "";
            }
        }

        /// The process that holds this install's files, or null.
        static string Busy(string folder) {
            string root=Path.GetFullPath(folder).TrimEnd('\\')+"\\";
            foreach(string name in new[]{"larp","larp-compat","Liveleek","Liveleek.Update"})
                foreach(var p in Process.GetProcessesByName(name))
                    using(p)
                        try {
                            if(!p.HasExited && p.MainModule.FileName.StartsWith(root,StringComparison.OrdinalIgnoreCase))
                                return name.StartsWith("larp",StringComparison.Ordinal) ? "Close the game first." : "Close Liveleek first.";
                        } catch(System.ComponentModel.Win32Exception) { } catch(InvalidOperationException) { }
            return null;
        }

        internal static PackageUpdate.Result Apply(string folder,Action<string> progress) {
            if(!IsInstall(folder)) throw new InvalidOperationException("Choose the folder that contains your installed Liveleek.exe.");
            string busy=Busy(folder);
            if(busy!=null) throw new InvalidOperationException(busy);
            string installed=Installed(folder);
            if(Newer(installed,Version)) throw new InvalidOperationException("This folder already has Liveleek "+installed+", which is newer than this hotfix. Nothing was changed.");
            string zip=Path.Combine(Path.GetTempPath(),"liveleek-hotfix-"+Guid.NewGuid().ToString("N")+".zip");
            try {
                progress("Unpacking the update...");
                using(var from=Assembly.GetExecutingAssembly().GetManifestResourceStream("Update.zip"))
                using(var to=new FileStream(zip,FileMode.CreateNew,FileAccess.Write,FileShare.None)) from.CopyTo(to);
                return PackageUpdate.Apply(folder,zip,Resource("Update.sha256").Split(' ')[0],progress);
            } finally { try { File.Delete(zip); } catch(IOException) { } catch(UnauthorizedAccessException) { } }
        }
    }

    internal sealed class Window : Form {
        static readonly Color Back=Color.FromArgb(15,12,26), Field=Color.FromArgb(31,26,48), Ink=Color.FromArgb(240,238,248),
            Muted=Color.FromArgb(172,166,192), Accent=Color.FromArgb(232,72,140);
        readonly TextBox folder=new TextBox { BorderStyle=BorderStyle.FixedSingle, BackColor=Field, ForeColor=Ink };
        readonly Label found=new Label { ForeColor=Muted }, status=new Label { ForeColor=Ink };
        readonly ProgressBar bar=new ProgressBar { Style=ProgressBarStyle.Marquee, Visible=false };
        readonly Button browse, run, open;
        bool working;

        static Button Make(string text,Color back) {
            var button=new Button { Text=text, FlatStyle=FlatStyle.Flat, BackColor=back, ForeColor=Color.White };
            button.FlatAppearance.BorderSize=0;
            return button;
        }

        internal Window() {
            SuspendLayout();
            AutoScaleDimensions=new SizeF(96,96); AutoScaleMode=AutoScaleMode.Dpi;
            Text="Liveleek Hotfix "+Program.Version; ClientSize=new Size(600,292); BackColor=Back; ForeColor=Ink;
            Font=new Font("Segoe UI",10); FormBorderStyle=FormBorderStyle.FixedDialog; MaximizeBox=false;
            StartPosition=FormStartPosition.CenterScreen;
            using(var icon=Assembly.GetExecutingAssembly().GetManifestResourceStream("Liveleek.ico")) Icon=new Icon(icon);
            browse=Make("Browse...",Field); run=Make("Update Liveleek",Accent); open=Make("Open Liveleek",Field); open.Visible=false;
            var about=new Label { ForeColor=Muted, Text="Fixes \"Unsupported update entry: bin/larp-compat.exe\".\n"+
                "Updates any older Liveleek to "+Program.Version+". Settings, saves and mods stay." };
            var caption=new Label { Text="Your Liveleek folder" };
            Put(about,24,20,552,48); Put(caption,24,80,552,22); Put(folder,24,106,436,27); Put(browse,470,105,106,28);
            Put(found,24,138,552,22); Put(status,24,168,552,60); Put(bar,24,232,552,6); Put(run,24,246,180,34); Put(open,214,246,150,34);
            folder.TextChanged+=(s,e)=>Describe();
            browse.Click+=(s,e)=>{
                using(var picker=new FolderBrowserDialog { Description="Choose the folder that contains Liveleek.exe", SelectedPath=folder.Text })
                    if(picker.ShowDialog(this)==DialogResult.OK) folder.Text=picker.SelectedPath;
            };
            run.Click+=async (s,e)=>await Update(folder.Text.Trim());
            open.Click+=(s,e)=>{
                try { Process.Start(new ProcessStartInfo(Path.Combine(folder.Text.Trim(),"Liveleek.exe")) { WorkingDirectory=folder.Text.Trim() }); Close(); }
                catch(Exception error) { status.Text=error.Message; }
            };
            FormClosing+=(s,e)=>{ if(working) e.Cancel=true; };
            folder.Text=Program.Find(); Describe();
            ResumeLayout(true);
        }
        void Put(Control control,int x,int y,int w,int h) { control.SetBounds(x,y,w,h); Controls.Add(control); }

        void Describe() {
            string at=folder.Text.Trim();
            bool ok=Program.IsInstall(at);
            string version=ok ? Program.Installed(at) : "";
            found.Text=ok ? "Found Liveleek "+(version.Length==0 ? "(version not known)" : version) : "Choose the folder that contains Liveleek.exe.";
            run.Enabled=ok && !working;
        }

        async Task Update(string at) {
            working=true; run.Enabled=browse.Enabled=folder.Enabled=false; open.Visible=false; bar.Visible=true;
            var messages=new Progress<string>(text=>{ if(working) status.Text=text; });
            string end;
            try { end=PackageUpdate.Summary(await Task.Run(()=>Program.Apply(at,((IProgress<string>)messages).Report))); open.Visible=true; }
            catch(Exception error) { end=error.GetBaseException().Message; }
            working=false; bar.Visible=false; browse.Enabled=folder.Enabled=true; status.Text=end; Describe();
        }

        internal void Preview(string file) {
            Show(); Application.DoEvents();
            using(var image=new Bitmap(Width,Height)) { DrawToBitmap(image,new Rectangle(0,0,Width,Height)); image.Save(file); }
        }
    }
}
