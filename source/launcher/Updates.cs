using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace Liveleek {
    internal sealed partial class Launcher {
        Control Updates() {
            var rows=Rows(); Columns(rows);
            var path=Input("");
            var checksum=Input("");
            Row(rows,"Update ZIP",path,Action("Browse...",()=>Apply(()=>{
                using(var picker=new OpenFileDialog { Filter="Liveleek update ZIP (*.zip)|*.zip", CheckFileExists=true }) {
                    if(picker.ShowDialog(DialogOwner)==DialogResult.OK) path.Text=picker.FileName;
                }
            })));
            Row(rows,"SHA-256",checksum);
            var help=Label("Use the checksum published with the update. Liveleek closes while its files are replaced.",10,false,Theme.Muted);
            help.AutoSize=true; help.MaximumSize=new Size(480,0);
            Row(rows,"Before updating",help);
            var automatic=new DarkCheck { Text=profile.CheckUpdates?"Enabled":"Disabled", AccessibleName="Check for updates when Liveleek starts",
                Checked=profile.CheckUpdates, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            automatic.CheckedChanged+=(s,e)=>Apply(()=>{ automatic.Text=automatic.Checked?"Enabled":"Disabled"; profile.CheckUpdates=automatic.Checked; profile.SkippedUpdate=""; Save(); });
            Row(rows,"Check at start",automatic,Action("Check for updates",()=>Apply(()=>{
                if(Running) throw new InvalidOperationException("Close the game before updating Liveleek.");
                if(!AutoUpdate.CheckNow(DialogOwner,install,profile)) return;
                if(webBackend) webCloseRequested=true;
                else Close();
            }),true));
            Row(rows,"",Action("Apply update",()=>Apply(()=>{
                if(Running) throw new InvalidOperationException("Close the game before applying an update.");
                string zip=Path.GetFullPath(path.Text.Trim());
                string hash=checksum.Text.Trim();
                if(!File.Exists(zip)) throw new FileNotFoundException("Choose a Liveleek update ZIP.");
                if(!PackageUpdate.ValidChecksum(hash)) throw new InvalidOperationException("Enter the update's published SHA-256 checksum.");
                if(MessageBox.Show(DialogOwner,"Close Liveleek and apply the selected update?","Liveleek update",
                    MessageBoxButtons.OKCancel,MessageBoxIcon.Question)!=DialogResult.OK) return;
                string helperDir=Path.Combine(install.Root,"temp","liveleek-update-"+Guid.NewGuid().ToString("N"));
                Directory.CreateDirectory(helperDir);
                string helper=Path.Combine(helperDir,"Liveleek.Update.exe");
                File.Copy(Application.ExecutablePath,helper);
                var start=new ProcessStartInfo(helper) {
                    UseShellExecute=false,
                    Arguments=String.Join(" ",new[]{"--apply-liveleek-update",Install.Quote(install.Root),
                        Install.Quote(zip),hash,Process.GetCurrentProcess().Id.ToString()})
                };
                using(var process=Process.Start(start)) {
                    if(process==null) throw new InvalidOperationException("Could not start the Liveleek update.");
                }
                if(webBackend) webCloseRequested=true;
                else Close();
            }),true));
            return Page("Updates","Liveleek checks GitHub for a newer release when it starts. You can also install an update ZIP by hand.",Scrolling(rows));
        }
    }

    internal static class UpdateWindow {
        /// `reopen`: started by AutoUpdate, Liveleek opens again by itself once the files are in.
        internal static int ApplyAndWait(string install,string zip,string checksum,int parentId,bool reopen=false) {
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            int exitCode=1;
            using(var window=new Form { Text="Liveleek Update", ClientSize=new Size(540,200),
                StartPosition=FormStartPosition.CenterScreen, FormBorderStyle=FormBorderStyle.FixedDialog,
                MaximizeBox=false, MinimizeBox=false, BackColor=Theme.Base, ForeColor=Theme.Text, Font=Theme.Font(10) }) {
                var status=new Label { Text="Waiting for Liveleek to close...", Dock=DockStyle.Fill, Padding=new Padding(18) };
                var progress=new ProgressBar { Style=ProgressBarStyle.Marquee, Dock=DockStyle.Bottom, Height=9 };
                var open=new Button { Text="Open Liveleek", Dock=DockStyle.Bottom, Height=42, Visible=false };
                open.Click+=(s,e)=>{
                    try { Process.Start(Path.Combine(install,"Liveleek.exe")); window.Close(); }
                    catch(Exception error) { status.Text=error.Message; }
                };
                window.Controls.Add(status); window.Controls.Add(open); window.Controls.Add(progress);
                bool updating=true;
                window.FormClosing+=(s,e)=>{ if(updating) e.Cancel=true; };
                window.Shown+=async (s,e)=>{
                    var messages=new Progress<string>(value=>{ if(updating) status.Text=value; });
                    try {
                        var result=await Task.Run(()=>{
                            Process parent=null;
                            try { if(parentId>0) parent=Process.GetProcessById(parentId); } catch(ArgumentException) { }
                            using(parent)
                                if(parent!=null && !parent.WaitForExit(30000))
                                    throw new InvalidOperationException("Liveleek is still open. Close it and try again.");
                            return PackageUpdate.Apply(install,zip,checksum,((IProgress<string>)messages).Report);
                        });
                        exitCode=0; status.Text=PackageUpdate.Summary(result); open.Visible=true;
                        if(reopen) {
                            AutoUpdate.CleanDownload(zip);
                            updating=false;
                            await Task.Delay(1200);
                            open.PerformClick();
                        }
                    } catch(Exception error) {
                        status.Text=error.Message;
                    } finally { updating=false; progress.Visible=false; }
                };
                Application.Run(window);
            }
            return exitCode;
        }
    }
}
