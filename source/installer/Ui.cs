using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.IO;
using System.Reflection;
using System.Windows.Forms;

namespace LiveleekSetup {
    /// The launcher's palette (launcher/Art.cs Theme, the approved HTML v2) and its artwork.
    internal static class Theme {
        public static readonly Color Base = Color.FromArgb(16, 14, 28), Card = Color.FromArgb(25, 21, 38),
            Card2 = Color.FromArgb(32, 27, 51), Input = Color.FromArgb(32, 26, 49), Line = Color.FromArgb(50, 43, 72),
            Text = Color.FromArgb(243, 240, 255), Muted = Color.FromArgb(169, 162, 194),
            Violet = Color.FromArgb(167, 136, 255), Purple = Color.FromArgb(139, 88, 241), Cyan = Color.FromArgb(98, 233, 246),
            Danger = Color.FromArgb(255, 122, 160), Good = Color.FromArgb(98, 233, 190);
        public static Font Font(float size, bool bold = false) { return new Font("Segoe UI", size, bold ? FontStyle.Bold : FontStyle.Regular, GraphicsUnit.Point); }
        public static Font Semibold(float size) { return new Font("Segoe UI Semibold", size, FontStyle.Regular, GraphicsUnit.Point); }

        static Image skyline, logo;
        public static Image Skyline => skyline ?? (skyline = Load("Skyline.png"));
        public static Image Logo => logo ?? (logo = Load("HeaderLogo.png"));
        public static Icon AppIcon {
            get { using (var s = Assembly.GetExecutingAssembly().GetManifestResourceStream("LiveleekSetup.Liveleek.ico")) return s == null ? null : new Icon(s); }
        }
        static Image Load(string name) {
            using (var s = Assembly.GetExecutingAssembly().GetManifestResourceStream("LiveleekSetup." + name))
                return s == null ? new Bitmap(1, 1) : new Bitmap(Image.FromStream(s));
        }

        public static GraphicsPath Round(RectangleF r, float radius) {
            var p = new GraphicsPath();
            float d = radius * 2;
            if (d <= 0) { p.AddRectangle(r); return p; }
            p.AddArc(r.X, r.Y, d, d, 180, 90);
            p.AddArc(r.Right - d, r.Y, d, d, 270, 90);
            p.AddArc(r.Right - d, r.Bottom - d, d, d, 0, 90);
            p.AddArc(r.X, r.Bottom - d, d, d, 90, 90);
            p.CloseFigure();
            return p;
        }

        public static void Smooth(Graphics g) {
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.TextRenderingHint = TextRenderingHint.ClearTypeGridFit;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
        }

        /// The image scaled to cover `bounds`, anchored `anchorX` (0 left .. 1 right) across.
        public static void Cover(Graphics g, Image image, Rectangle bounds, float anchorX = 0.5f) {
            float scale = Math.Max((float)bounds.Width / image.Width, (float)bounds.Height / image.Height);
            float w = image.Width * scale, h = image.Height * scale;
            g.DrawImage(image, new RectangleF(bounds.X + (bounds.Width - w) * anchorX, bounds.Y + (bounds.Height - h) / 2, w, h));
        }
    }

    /// A control that paints itself over whatever its parent painted beneath it.
    internal class Painted : Control {
        public Painted() {
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.ResizeRedraw |
                ControlStyles.UserPaint | ControlStyles.SupportsTransparentBackColor, true);
            BackColor = Color.Transparent;
            ForeColor = Theme.Text;
        }
    }

    /// The launcher's pill buttons: violet-to-purple for the main action, outlined otherwise.
    internal sealed class GlowButton : Painted {
        public bool Primary;
        bool hover, down;
        public GlowButton(string text, bool primary) {
            Text = text; Primary = primary; Cursor = Cursors.Hand; Font = Theme.Semibold(10.5f);
            Size = new Size(primary ? 150 : 120, 42); TabStop = true;
        }
        protected override void OnMouseEnter(EventArgs e) { hover = true; Invalidate(); base.OnMouseEnter(e); }
        protected override void OnMouseLeave(EventArgs e) { hover = down = false; Invalidate(); base.OnMouseLeave(e); }
        protected override void OnMouseDown(MouseEventArgs e) { down = true; Invalidate(); base.OnMouseDown(e); }
        protected override void OnMouseUp(MouseEventArgs e) { down = false; Invalidate(); base.OnMouseUp(e); }
        protected override void OnEnabledChanged(EventArgs e) { Cursor = Enabled ? Cursors.Hand : Cursors.Default; Invalidate(); base.OnEnabledChanged(e); }
        protected override void OnGotFocus(EventArgs e) { Invalidate(); base.OnGotFocus(e); }
        protected override void OnLostFocus(EventArgs e) { Invalidate(); base.OnLostFocus(e); }
        protected override bool IsInputKey(Keys key) { return key == Keys.Enter || key == Keys.Space || base.IsInputKey(key); }
        protected override void OnKeyDown(KeyEventArgs e) { if (e.KeyCode == Keys.Enter || e.KeyCode == Keys.Space) OnClick(EventArgs.Empty); base.OnKeyDown(e); }
        protected override void OnPaint(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            var r = new RectangleF(1.5f, 1.5f, Width - 3, Height - 3);
            using (var path = Theme.Round(r, r.Height / 2)) {
                if (Primary) {
                    Color a = Enabled ? (hover ? Color.FromArgb(186, 160, 255) : Theme.Violet) : Color.FromArgb(70, 62, 98);
                    Color b = Enabled ? (down ? Color.FromArgb(110, 66, 210) : Theme.Purple) : Color.FromArgb(58, 50, 84);
                    using (var fill = new LinearGradientBrush(r, a, b, LinearGradientMode.Horizontal)) g.FillPath(fill, path);
                    if (Enabled && (hover || Focused))
                        using (var glow = new Pen(Color.FromArgb(150, Theme.Cyan), 1.5f)) g.DrawPath(glow, path);
                } else {
                    using (var fill = new SolidBrush(hover && Enabled ? Theme.Card2 : Color.FromArgb(230, Theme.Card))) g.FillPath(fill, path);
                    using (var pen = new Pen(Focused || hover ? Theme.Violet : Theme.Line, 1.2f)) g.DrawPath(pen, path);
                }
            }
            TextRenderer.DrawText(g, Text, Font, Rectangle.Round(r), Enabled ? Theme.Text : Theme.Muted,
                TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
        }
    }

    /// The launcher's switch.
    internal sealed class Toggle : Painted {
        bool on;
        public event EventHandler Changed;
        public bool Checked { get => on; set { if (on == value) return; on = value; Invalidate(); Changed?.Invoke(this, EventArgs.Empty); } }
        public Toggle() { Size = new Size(46, 26); Cursor = Cursors.Hand; TabStop = true; }
        protected override void OnClick(EventArgs e) { if (Enabled) Checked = !Checked; base.OnClick(e); }
        protected override bool IsInputKey(Keys key) { return key == Keys.Space || base.IsInputKey(key); }
        protected override void OnKeyDown(KeyEventArgs e) { if (e.KeyCode == Keys.Space && Enabled) Checked = !Checked; base.OnKeyDown(e); }
        protected override void OnGotFocus(EventArgs e) { Invalidate(); base.OnGotFocus(e); }
        protected override void OnLostFocus(EventArgs e) { Invalidate(); base.OnLostFocus(e); }
        protected override void OnPaint(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            var r = new RectangleF(1, 2, Width - 2, Height - 4);
            using (var path = Theme.Round(r, r.Height / 2)) {
                if (on) using (var fill = new LinearGradientBrush(r, Theme.Violet, Theme.Purple, LinearGradientMode.Horizontal)) g.FillPath(fill, path);
                else using (var fill = new SolidBrush(Theme.Input)) g.FillPath(fill, path);
                using (var pen = new Pen(Focused ? Theme.Cyan : on ? Theme.Violet : Theme.Line, 1f)) g.DrawPath(pen, path);
            }
            float d = r.Height - 6, x = on ? r.Right - d - 3 : r.X + 3;
            using (var knob = new SolidBrush(Enabled ? (on ? Color.White : Theme.Muted) : Theme.Line)) g.FillEllipse(knob, x, r.Y + 3, d, d);
        }
    }

    /// One component: its name, what it is for, where it comes from, and a switch or a badge.
    internal sealed class ComponentCard : Painted {
        public readonly Component Item;
        public readonly Toggle Switch = new Toggle();
        public ComponentCard(Component item) {
            Item = item; Height = 62;
            Switch.Checked = item.Selected;
            // A required component has no switch: it is installed (or already there).
            Switch.Visible = item.Present == null && !item.Required;
            Switch.Changed += (s, e) => { Item.Selected = Switch.Checked; Invalidate(); };
            Controls.Add(Switch);
        }
        protected override void OnResize(EventArgs e) { Switch.Location = new Point(Width - Switch.Width - 18, (Height - Switch.Height) / 2); base.OnResize(e); }
        protected override void OnClick(EventArgs e) { if (Switch.Visible) Switch.Checked = !Switch.Checked; base.OnClick(e); }
        protected override void OnPaint(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            var r = new RectangleF(0.5f, 0.5f, Width - 1, Height - 1);
            using (var path = Theme.Round(r, 12)) {
                using (var fill = new SolidBrush(Item.Selected ? Color.FromArgb(240, 36, 29, 58) : Color.FromArgb(235, Theme.Card))) g.FillPath(fill, path);
                using (var pen = new Pen(Item.Selected ? Color.FromArgb(160, Theme.Violet) : Theme.Line, 1f)) g.DrawPath(pen, path);
            }
            if (Item.Selected) using (var bar = new LinearGradientBrush(new RectangleF(0, 10, 3, Height - 20), Theme.Cyan, Theme.Violet, LinearGradientMode.Vertical))
                g.FillRectangle(bar, 0, 12, 3, Height - 24);
            int right = Width - Switch.Width - 34;
            string badgeText = Badge;
            if (badgeText != null) using (var f = Theme.Semibold(8.5f)) right = Width - TextRenderer.MeasureText(badgeText, f).Width - 50;
            using (var title = Theme.Semibold(10.5f)) TextRenderer.DrawText(g, Item.Title, title, new Rectangle(18, 7, right - 18, 22), Theme.Text, TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
            using (var small = Theme.Font(8.5f)) {
                TextRenderer.DrawText(g, Item.Detail, small, new Rectangle(18, 27, right - 18, 18), Theme.Muted, TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
                string from = Item.Source + (Item.Present == null ? " · " + Mb(Item.Size) : "");
                TextRenderer.DrawText(g, from, small, new Rectangle(18, 42, right - 18, 18), Color.FromArgb(130, Theme.Cyan), TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
            }
            if (badgeText != null) {
                // Green for what is there already, violet for a required one Setup installs.
                Color tone = Item.Present != null ? Theme.Good : Theme.Violet;
                using (var f = Theme.Semibold(8.5f)) {
                    var size = TextRenderer.MeasureText(badgeText, f);
                    var badge = new RectangleF(Width - size.Width - 34, (Height - 26) / 2f, size.Width + 18, 26);
                    using (var path = Theme.Round(badge, 13)) {
                        using (var fill = new SolidBrush(Color.FromArgb(40, tone))) g.FillPath(fill, path);
                        using (var pen = new Pen(Color.FromArgb(140, tone))) g.DrawPath(pen, path);
                    }
                    TextRenderer.DrawText(g, badgeText, f, Rectangle.Round(badge), Item.Present != null ? Theme.Good : Theme.Text, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                }
            }
        }
        /// "Installed" (and the like), "Will be installed" for a required one, else none (a switch).
        string Badge => Item.Present ?? (Item.Required ? "Will be installed" : null);
        internal static string Mb(long bytes) { return bytes < (1 << 20) ? "1 MB" : (bytes >> 20) + " MB"; }
    }

    /// A rounded path box: borderless text box and a Browse button.
    internal sealed class PathField : Painted {
        public readonly TextBox Box = new TextBox { BorderStyle = BorderStyle.None, BackColor = Theme.Input, ForeColor = Theme.Text };
        public readonly GlowButton Browse = new GlowButton("Browse", false) { Size = new Size(104, 38) };
        public string Caption, Note;
        public Color NoteColor = Theme.Muted;
        public PathField(string caption) {
            Caption = caption; Height = 92; Box.Font = Theme.Font(10);
            Controls.Add(Box); Controls.Add(Browse);
            Box.TextChanged += (s, e) => Invalidate();
        }
        protected override void OnResize(EventArgs e) {
            Browse.Location = new Point(Width - Browse.Width, 26);
            Box.Location = new Point(16, 26 + (38 - Box.PreferredHeight) / 2);
            Box.Width = Width - Browse.Width - 12 - 32;
            base.OnResize(e);
        }
        protected override void OnPaint(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            using (var f = Theme.Semibold(9.5f)) TextRenderer.DrawText(g, Caption, f, new Point(0, 2), Theme.Text, TextFormatFlags.NoPrefix);
            var r = new RectangleF(0.5f, 26.5f, Width - Browse.Width - 12 - 1, 37);
            using (var path = Theme.Round(r, 10)) {
                using (var fill = new SolidBrush(Theme.Input)) g.FillPath(fill, path);
                using (var pen = new Pen(Box.Focused ? Theme.Violet : Theme.Line)) g.DrawPath(pen, path);
            }
            if (!string.IsNullOrEmpty(Note))
                using (var f = Theme.Font(8.75f)) TextRenderer.DrawText(g, Note, f, new Rectangle(2, 68, Width, 22), NoteColor, TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
        }
    }

    /// A cyan-to-violet progress line.
    internal sealed class Meter : Painted {
        double value;
        public double Value { get => value; set { this.value = Math.Max(0, Math.Min(1, value)); Invalidate(); } }
        public Meter() { Height = 10; }
        protected override void OnPaint(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            var r = new RectangleF(0.5f, 0.5f, Width - 1, Height - 1);
            using (var path = Theme.Round(r, r.Height / 2)) using (var fill = new SolidBrush(Theme.Input)) g.FillPath(fill, path);
            if (value <= 0) return;
            var done = new RectangleF(r.X, r.Y, Math.Max(r.Height, (float)(r.Width * value)), r.Height);
            using (var path = Theme.Round(done, r.Height / 2))
            using (var fill = new LinearGradientBrush(new RectangleF(r.X, r.Y, r.Width, r.Height), Theme.Cyan, Theme.Purple, LinearGradientMode.Horizontal)) g.FillPath(fill, path);
        }
    }

    /// A link that opens its address in the player's browser (license terms).
    internal sealed class Link : Painted {
        public string Address;
        bool hover;
        public Link(string text, string address) {
            Text = text; Address = address; Cursor = Cursors.Hand; TabStop = true; Font = Theme.Font(9);
        }
        protected override void OnMouseEnter(EventArgs e) { hover = true; Invalidate(); base.OnMouseEnter(e); }
        protected override void OnMouseLeave(EventArgs e) { hover = false; Invalidate(); base.OnMouseLeave(e); }
        protected override bool IsInputKey(Keys key) { return key == Keys.Enter || key == Keys.Space || base.IsInputKey(key); }
        protected override void OnKeyDown(KeyEventArgs e) { if (e.KeyCode == Keys.Enter || e.KeyCode == Keys.Space) OnClick(EventArgs.Empty); base.OnKeyDown(e); }
        protected override void OnClick(EventArgs e) {
            try { System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(Address) { UseShellExecute = true })?.Dispose(); }
            catch (Exception) { MessageBox.Show(FindForm(), "Open this address in your browser:\n\n" + Address, "Liveleek Setup", MessageBoxButtons.OK, MessageBoxIcon.Information); }
            base.OnClick(e);
        }
        protected override void OnPaint(PaintEventArgs e) {
            Theme.Smooth(e.Graphics);
            using (var f = new Font(Font, hover || Focused ? FontStyle.Underline : FontStyle.Regular))
                TextRenderer.DrawText(e.Graphics, Text + " ↗", f, ClientRectangle, Theme.Cyan, TextFormatFlags.NoPrefix | TextFormatFlags.SingleLine | TextFormatFlags.VerticalCenter);
        }
    }

    /// Text that wraps, painted over the window's backdrop.
    internal sealed class Words : Painted {
        public Font TextFont = Theme.Font(10);
        public Color Color = Theme.Muted;
        /// One line, cut with an ellipsis (paths), instead of wrapping.
        public bool SingleLine;
        public Words(string text, float size = 10, bool bold = false, Color? color = null) {
            Text = text; TextFont = bold ? Theme.Semibold(size) : Theme.Font(size); Color = color ?? Theme.Muted;
        }
        protected override void OnTextChanged(EventArgs e) { Invalidate(); base.OnTextChanged(e); }
        protected override void OnPaint(PaintEventArgs e) {
            Theme.Smooth(e.Graphics);
            var flags = TextFormatFlags.NoPrefix | TextFormatFlags.NoPadding |
                (SingleLine ? TextFormatFlags.PathEllipsis | TextFormatFlags.EndEllipsis | TextFormatFlags.SingleLine : TextFormatFlags.WordBreak);
            TextRenderer.DrawText(e.Graphics, Text, TextFont, ClientRectangle, Color, flags);
        }
    }
}
