using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace LiveleekSetup {
    /// The installer's window: borderless, the launcher's skyline behind a darkened left side,
    /// and four steps: welcome, folders, extras, install.
    internal sealed class SetupForm : Form {
        const int Left0 = 56, ContentWidth = 600, BodyTop = 222;
        readonly Payload payload;
        readonly string[] steps = { "Welcome", "Folders", "Extras", "Install" };
        int step;
        readonly List<Control>[] pages = { new List<Control>(), new List<Control>(), new List<Control>(), new List<Control>() };
        readonly GlowButton next = new GlowButton("Next", true), back = new GlowButton("Back", false);
        readonly Painted close = new Painted(), minimize = new Painted();
        readonly PathField game = new PathField("Game folder"), target = new PathField("Install Liveleek in");
        readonly Toggle desktop = new Toggle { Checked = true }, startMenu = new Toggle { Checked = true };
        readonly Words title = new Words("", 22, true, Theme.Text), subtitle = new Words("", 10.5f);
        readonly Words welcome = new Words(""), status = new Words("", 10, false, Theme.Text), details = new Words("", 9);
        readonly Meter meter = new Meter();
        readonly List<ComponentCard> cards = new List<ComponentCard>();
        readonly Words extrasTotal = new Words("", 9.5f, false, Theme.Cyan);
        List<Component> catalog;
        CancellationTokenSource cancel;
        bool installing, finished;
        string installedTo;

        public SetupForm(Payload payload) {
            this.payload = payload;
            Text = "Liveleek Setup";
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.CenterScreen;
            AutoScaleMode = AutoScaleMode.Dpi;
            ClientSize = new Size(1080, 720);
            BackColor = Theme.Base; ForeColor = Theme.Text;
            Font = Theme.Font(10);
            DoubleBuffered = true;
            Icon = Theme.AppIcon;
            KeyPreview = true;

            Add(-1, title, Left0, 148, ContentWidth, 54);
            Add(-1, subtitle, Left0 + 1, 200, ContentWidth, 28);
            subtitle.SingleLine = true;

            // Welcome
            Add(0, welcome, Left0, BodyTop + 22, ContentWidth, 300);

            // Folders
            Add(1, game, Left0, BodyTop + 20, ContentWidth, 92);
            Add(1, target, Left0, BodyTop + 128, ContentWidth, 92);
            Add(1, new Words("Desktop shortcut", 10, true, Theme.Text), Left0 + 60, BodyTop + 250, 220, 24);
            Add(1, desktop, Left0, BodyTop + 247, 46, 26);
            Add(1, new Words("Start menu shortcut", 10, true, Theme.Text), Left0 + 340, BodyTop + 250, 240, 24);
            Add(1, startMenu, Left0 + 280, BodyTop + 247, 46, 26);
            game.Browse.Click += (s, e) => Pick(game, "Choose the folder that holds " + Engine.GameName);
            target.Browse.Click += (s, e) => Pick(target, "Choose where to install Liveleek");
            game.Box.TextChanged += (s, e) => GameChanged();
            target.Box.TextChanged += (s, e) => Validate();

            // Extras: cards are made when the page opens (they depend on the install folder).
            Add(2, extrasTotal, Left0, 652, 360, 22);

            // Install
            Add(3, status, Left0, BodyTop + 24, ContentWidth, 48);
            Add(3, meter, Left0, BodyTop + 80, ContentWidth, 10);
            Add(3, details, Left0, BodyTop + 104, ContentWidth, 300);

            Add(-1, back, Left0 + ContentWidth - 150 - 12 - 120, 640, 120, 42);
            Add(-1, next, Left0 + ContentWidth - 150, 640, 150, 42);
            back.Click += (s, e) => Go(step - 1);
            next.Click += (s, e) => Next();

            foreach (var (button, glyph) in new[] { (close, "✕"), (minimize, "—") }) {
                button.Size = new Size(46, 34); button.Cursor = Cursors.Hand; button.Text = glyph;
                bool hot = false;
                button.MouseEnter += (s, e) => { hot = true; button.Invalidate(); };
                button.MouseLeave += (s, e) => { hot = false; button.Invalidate(); };
                var b = button;
                button.Paint += (s, e) => {
                    Theme.Smooth(e.Graphics);
                    if (hot) using (var fill = new SolidBrush(b == close ? Color.FromArgb(200, 180, 40, 90) : Color.FromArgb(120, Theme.Card2))) e.Graphics.FillRectangle(fill, b.ClientRectangle);
                    using (var f = Theme.Font(10)) TextRenderer.DrawText(e.Graphics, b.Text, f, b.ClientRectangle, Theme.Text, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter);
                };
                Controls.Add(button);
            }
            close.Location = new Point(ClientSize.Width - 46, 0);
            minimize.Location = new Point(ClientSize.Width - 92, 0);
            close.Click += (s, e) => Close();
            minimize.Click += (s, e) => WindowState = FormWindowState.Minimized;

            Prefill();
            Go(0);
        }

        void Add(int page, Control c, int x, int y, int w, int h) {
            c.Bounds = new Rectangle(x, y, w, h);
            Controls.Add(c);
            if (page >= 0) pages[page].Add(c);
        }

        // ------------------------------------------------------------ backdrop

        protected override void OnPaintBackground(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            var all = ClientRectangle;
            Theme.Cover(g, Theme.Skyline, all, 0.85f);
            // Darken the left for the content; the city stays bright on the right.
            using (var shade = new LinearGradientBrush(all, Color.FromArgb(248, Theme.Base), Color.FromArgb(0, Theme.Base), LinearGradientMode.Horizontal)) {
                var blend = new ColorBlend {
                    Colors = new[] { Color.FromArgb(250, Theme.Base), Color.FromArgb(242, Theme.Base), Color.FromArgb(150, Theme.Base), Color.FromArgb(20, Theme.Base) },
                    Positions = new[] { 0f, 0.58f, 0.76f, 1f }
                };
                shade.InterpolationColors = blend;
                g.FillRectangle(shade, all);
            }
            using (var top = new LinearGradientBrush(new Rectangle(0, 0, all.Width, 120), Color.FromArgb(160, Theme.Base), Color.FromArgb(0, Theme.Base), LinearGradientMode.Vertical))
                g.FillRectangle(top, 0, 0, all.Width, 120);
            // Logo and wordmark.
            var logo = Theme.Logo;
            g.DrawImage(logo, new Rectangle(Left0, 34, (int)(logo.Width * 64f / logo.Height), 64));
            int x = Left0 + (int)(logo.Width * 64f / logo.Height) + 18;
            using (var word = new Font("Segoe UI Black", 24, FontStyle.Bold))
            using (var brush = new LinearGradientBrush(new Rectangle(x, 38, 260, 40), Theme.Cyan, Theme.Violet, LinearGradientMode.Horizontal))
                g.DrawString("LIVELEEK", word, brush, x - 4, 34);
            using (var f = Theme.Semibold(9.5f))
                TextRenderer.DrawText(g, "SETUP  ·  " + (payload?.Version ?? ""), f, new Point(x, 78), Theme.Muted, TextFormatFlags.NoPrefix);
            // Steps.
            int sx = Left0, sy = 120;
            for (int i = 0; i < steps.Length; i++) {
                bool now = i == step, done = i < step;
                using (var f = now ? Theme.Semibold(9.5f) : Theme.Font(9.5f)) {
                    var size = TextRenderer.MeasureText(steps[i], f);
                    var pill = new RectangleF(sx, sy, size.Width + 30, 26);
                    using (var path = Theme.Round(pill, 13)) {
                        if (now) using (var fill = new LinearGradientBrush(pill, Color.FromArgb(90, Theme.Violet), Color.FromArgb(60, Theme.Purple), LinearGradientMode.Horizontal)) g.FillPath(fill, path);
                        using (var pen = new Pen(now ? Theme.Violet : done ? Color.FromArgb(120, Theme.Cyan) : Theme.Line)) g.DrawPath(pen, path);
                    }
                    TextRenderer.DrawText(g, (done ? "✓ " : "") + steps[i], f, Rectangle.Round(pill), now ? Theme.Text : done ? Theme.Cyan : Theme.Muted,
                        TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                    sx += (int)pill.Width + 10;
                }
            }
            using (var pen = new Pen(Color.FromArgb(70, Theme.Violet))) g.DrawRectangle(pen, 0, 0, all.Width - 1, all.Height - 1);
        }

        protected override void OnMouseDown(MouseEventArgs e) {
            base.OnMouseDown(e);
            if (e.Button != MouseButtons.Left) return;
            Native.ReleaseCapture();
            Native.SendMessage(Handle, Native.WM_NCLBUTTONDOWN, (IntPtr)Native.HTCAPTION, IntPtr.Zero);
        }

        protected override void OnFormClosing(FormClosingEventArgs e) {
            if (installing) {
                if (MessageBox.Show(this, "Stop the install? Files copied so far stay in the install folder.", "Liveleek Setup",
                    MessageBoxButtons.YesNo, MessageBoxIcon.Warning) != DialogResult.Yes) { e.Cancel = true; return; }
                cancel?.Cancel();
            }
            base.OnFormClosing(e);
        }

        protected override void OnKeyDown(KeyEventArgs e) {
            if (e.KeyCode == Keys.Escape && !installing) Close();
            base.OnKeyDown(e);
        }

        // ------------------------------------------------------------ steps

        void Go(int to) {
            if (to < 0 || to > 3) return;
            step = to;
            if (step == 2) MakeCards();
            for (int i = 0; i < pages.Length; i++) foreach (var c in pages[i]) c.Visible = i == step;
            foreach (var card in cards) card.Visible = step == 2;
            back.Visible = step == 1 || step == 2;
            switch (step) {
                case 0:
                    // One Setup remembers, or one from before Setup existed in the folder it suggests.
                    var existing = Engine.RememberedInstall() ?? (Engine.IsInstall(target.Box.Text.Trim()) ? target.Box.Text.Trim() : null);
                    title.Text = existing != null ? "Update Liveleek" : "Welcome to Liveleek";
                    subtitle.Text = "Version " + payload.Version;
                    welcome.Text =
                        "Setup puts Liveleek in its own folder inside your game's folder, adds a desktop shortcut, and can fetch the extras it uses: " +
                        "Microsoft's WebView2 runtime for the launcher, NVIDIA's DLSS files and controller support.\n\n" +
                        (existing != null
                            ? "Liveleek " + Engine.VersionOf(existing) + " is installed in\n" + existing + "\n\nSetup updates it in place. Your settings, saves, caches, controls and DLLs stay as they are.\n\n"
                            : "If Liveleek is already in the folder you choose, Setup updates it in place and keeps your settings, saves and caches.\n\n") +
                        "You need your own unpacked copy of the game: the folder that holds " + Engine.GameName + ".";
                    next.Text = "Get started";
                    next.Enabled = true;
                    break;
                case 1:
                    title.Text = "Where is your game?";
                    subtitle.Text = "Liveleek goes in a folder of its own next to the game's files.";
                    next.Text = "Next";
                    Validate();
                    break;
                case 2:
                    title.Text = "Extras";
                    subtitle.Text = "Fetched from their makers and checked before use.";
                    next.Text = Engine.IsInstall(target.Box.Text.Trim()) ? "Update" : "Install";
                    next.Enabled = true;
                    Total();
                    break;
                case 3:
                    title.Text = Engine.IsInstall(target.Box.Text.Trim()) ? "Updating Liveleek" : "Installing Liveleek";
                    subtitle.Text = target.Box.Text.Trim();
                    next.Text = "Installing…";
                    next.Enabled = false;
                    break;
            }
            Invalidate();
        }

        void Next() {
            if (finished) { Finish(); return; }
            if (step == 0) Go(1);
            else if (step == 1) { if (Validate()) Go(2); }
            else if (step == 2) { Go(3); Run(); }
        }

        void Prefill() {
            string install = Engine.RememberedInstall();
            string g = install != null ? Engine.GameOfInstall(install) : null;
            g = g ?? Engine.RememberedGame();
            if (g == null) {
                // Setup extracted inside or next to the game's folder.
                for (string dir = Path.GetDirectoryName(payload.Folder); dir != null; dir = Path.GetDirectoryName(dir)) {
                    if (Engine.IsGame(dir)) { g = dir; break; }
                    string sibling = null;
                    try { sibling = Directory.GetDirectories(dir).FirstOrDefault(Engine.IsGame); }
                    catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { }
                    if (sibling != null) { g = sibling; break; }
                    if (Path.GetPathRoot(dir) == dir) break;
                }
            }
            game.Box.Text = g ?? "";
            target.Box.Text = install ?? Engine.DefaultTarget(g);
        }

        string lastDefault;
        void GameChanged() {
            string g = game.Box.Text.Trim();
            string suggested = Engine.DefaultTarget(g);
            // Follow the game folder until the player picks their own install folder.
            if (target.Box.Text.Trim().Length == 0 || Engine.Same(target.Box.Text.Trim(), lastDefault)) target.Box.Text = suggested;
            lastDefault = suggested;
            Validate();
        }

        new bool Validate() {
            string g = game.Box.Text.Trim(), t = target.Box.Text.Trim();
            bool gameOk = Engine.IsGame(g);
            game.Note = g.Length == 0 ? "The folder that holds " + Engine.GameName + "."
                : gameOk ? "✓ Found " + Engine.GameName : "No " + Engine.GameName + " in this folder.";
            game.NoteColor = g.Length == 0 ? Theme.Muted : gameOk ? Theme.Good : Theme.Danger;
            string problem = gameOk ? Engine.CheckTarget(t, g, payload) : null;
            if (!gameOk) { target.Note = "Choose the game folder first."; target.NoteColor = Theme.Muted; }
            else if (problem != null) { target.Note = problem; target.NoteColor = Theme.Danger; }
            else if (Engine.IsInstall(t)) {
                string v = Engine.VersionOf(t);
                bool newer = v.Length > 0 && Newer(v, payload.Version);
                target.Note = (newer ? "⚠ Replaces a newer Liveleek (" + v + "). " : "✓ Updates Liveleek " + (v.Length > 0 ? v : "") + ". ") + "Settings, saves and caches stay.";
                target.NoteColor = newer ? Theme.Danger : Theme.Good;
            } else { target.Note = "A new install. The folder is made if needed."; target.NoteColor = Theme.Muted; }
            game.Invalidate(); target.Invalidate();
            bool ok = gameOk && problem == null;
            if (step == 1) next.Enabled = ok;
            return ok;
        }

        static bool Newer(string a, string b) {
            int[] x = Numbers(a), y = Numbers(b);
            for (int i = 0; i < Math.Max(x.Length, y.Length); i++) {
                int p = i < x.Length ? x[i] : 0, q = i < y.Length ? y[i] : 0;
                if (p != q) return p > q;
            }
            return false;
        }
        internal static int[] Numbers(string v) {
            var list = new List<int>();
            foreach (string part in (v ?? "").Split('.')) { if (!int.TryParse(part, out int n)) break; list.Add(n); }
            return list.ToArray();
        }

        void Pick(PathField field, string caption) {
            string picked = Native.PickFolder(Handle, caption, field.Box.Text.Trim());
            if (picked != null) field.Box.Text = picked;
        }

        void MakeCards() {
            foreach (var c in cards) { Controls.Remove(c); c.Dispose(); }
            cards.Clear();
            string t = target.Box.Text.Trim();
            try { t = t.Length > 0 ? Path.GetFullPath(t) : null; } catch (Exception e) when (e is ArgumentException || e is NotSupportedException || e is IOException) { t = null; }
            catalog = Engine.Catalog(payload, t);
            int y = BodyTop + 8;
            foreach (var item in catalog) {
                var card = new ComponentCard(item) { Bounds = new Rectangle(Left0, y, ContentWidth, 62) };
                card.Switch.Changed += (s, e) => Total();
                Controls.Add(card); card.BringToFront();
                cards.Add(card);
                y += 68;
            }
        }

        void Total() {
            if (catalog == null) return;
            long bytes = catalog.Where(c => c.Selected && c.Present == null).Sum(c => c.Size);
            extrasTotal.Text = bytes == 0 ? "Nothing to download." : "About " + ComponentCard.Mb(bytes) + " to download.";
        }

        async void Run() {
            installing = true;
            cancel = new CancellationTokenSource();
            var plan = new InstallPlan {
                Game = game.Box.Text.Trim(), Target = Path.GetFullPath(target.Box.Text.Trim()),
                Desktop = desktop.Checked, StartMenu = startMenu.Checked,
                Downloads = catalog.Where(c => c.Selected && c.Present == null).ToList()
            };
            var log = new List<string>();
            var progress = new Progress<(double, string)>(p => {
                meter.Value = p.Item1;
                status.Text = p.Item2;
            });
            Engine.Report report = null;
            string failure = null;
            try {
                report = await Task.Run(() => Engine.Install(plan, payload, (f, line) => ((IProgress<(double, string)>)progress).Report((f, line)), cancel.Token));
            } catch (OperationCanceledException) {
                failure = "Stopped. Files copied so far are in the install folder; run Setup again to finish.";
            } catch (UnauthorizedAccessException) {
                failure = "Windows refused to write to " + plan.Target + ". Choose a folder you own, or run Setup as administrator.";
            } catch (Exception e) {
                failure = e.GetBaseException().Message;
            }
            installing = false;
            finished = true;
            installedTo = plan.Target;
            back.Visible = false;
            if (failure != null) {
                title.Text = "Setup did not finish";
                status.Text = failure; status.Color = Theme.Danger;
                next.Text = "Close"; next.Enabled = true;
                installedTo = null;
                return;
            }
            meter.Value = 1;
            title.Text = report.Updated ? "Liveleek is updated" : "Liveleek is ready";
            status.Text = report.Updated
                ? "Updated" + (string.IsNullOrEmpty(report.Previous) ? "" : " from " + report.Previous) + " to " + payload.Version + ". Your settings, saves and caches are untouched."
                : "Installed " + payload.Version + ". Open Liveleek, pick your profile and press Play.";
            status.Color = Theme.Text;
            var lines = new List<string> { report.Copied + " files copied, " + report.Kept + " already current." };
            if (report.PlayerKept > 0) lines.Add(report.PlayerKept + " of your own files (settings, controls, DLLs) were left as they are.");
            if (report.Moved > 0) lines.Add(report.Moved + " files an older version left were moved to the backup.");
            if (report.BackupFolder != null) lines.Add("Replaced files are kept in " + report.BackupFolder);
            foreach (var w in report.Warnings) lines.Add("⚠ " + w);
            if (report.Warnings.Count > 0) lines.Add("Run Setup again to retry the extras that did not install.");
            details.Text = string.Join("\n", lines);
            details.Color = report.Warnings.Count > 0 ? Theme.Danger : Theme.Muted;
            next.Text = "Open Liveleek"; next.Enabled = true;
            Invalidate();
        }

        /// Renders each step (the install step as it looks finished) to `folder` for design checks.
        internal void Preview(string folder) {
            Directory.CreateDirectory(folder);
            StartPosition = FormStartPosition.Manual;
            Location = new Point(-4000, -4000);
            ShowInTaskbar = false;
            Show();
            for (int i = 0; i < 4; i++) {
                Go(i);
                if (i == 3) {
                    meter.Value = 0.62; status.Text = "Downloading NVIDIA DLSS Super Resolution… 34 of 56 MB";
                    details.Text = "1204 files copied, 0 already current.";
                }
                Refresh();
                for (int k = 0; k < 10; k++) { Application.DoEvents(); System.Threading.Thread.Sleep(30); }
                using (var image = new Bitmap(ClientSize.Width, ClientSize.Height))
                using (var g = Graphics.FromImage(image)) {
                    IntPtr dc = g.GetHdc();
                    try { PrintWindow(Handle, dc, 3); } finally { g.ReleaseHdc(dc); }
                    image.Save(Path.Combine(folder, "step" + i + ".png"), System.Drawing.Imaging.ImageFormat.Png);
                }
            }
            Hide();
        }
        [System.Runtime.InteropServices.DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);

        void Finish() {
            if (installedTo != null) {
                try { Process.Start(new ProcessStartInfo(Path.Combine(installedTo, "Liveleek.exe")) { WorkingDirectory = installedTo, UseShellExecute = true })?.Dispose(); }
                catch (Exception e) { MessageBox.Show(this, e.Message, "Liveleek Setup", MessageBoxButtons.OK, MessageBoxIcon.Warning); return; }
            }
            Close();
        }
    }
}
