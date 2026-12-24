using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.IO;
using System.Reflection;
using System.Windows.Forms;

namespace LiveleekSetup {
    /// The launcher's palette (launcher/Art.cs Theme, the approved HTML v2) and its artwork.
    /// One scale for the whole window (1.3.59): every length in this program is written for 96 dpi and
    /// goes through Px, every font through Theme. Up to 1.3.58 the letters followed Windows' display
    /// scaling and the boxes around them did not: above 100 % the text was cut off.
    internal static class Dpi {
        public const int Width = 1080, Height = 720;
        public static float Scale = 1;
        public static int Px(float at96) { return (int)Math.Round(at96 * Scale); }
        public static Rectangle Px(float x, float y, float w, float h) { return new Rectangle(Px(x), Px(y), Px(w), Px(h)); }
        /// The screen's scaling, or less where the window would not fit its working area.
        public static float For(float dpi, Size area) {
            float fits = Math.Min((float)area.Width / Width, (float)area.Height / Height);
            return Math.Max(0.6f, Math.Min(dpi / 96f, fits));
        }
    }

    internal static class Theme {
        public static readonly Color Base = Color.FromArgb(16, 14, 28), Card = Color.FromArgb(25, 21, 38),
            Card2 = Color.FromArgb(32, 27, 51), Input = Color.FromArgb(32, 26, 49), Line = Color.FromArgb(50, 43, 72),
            Text = Color.FromArgb(243, 240, 255), Muted = Color.FromArgb(169, 162, 194),
            Violet = Color.FromArgb(167, 136, 255), Purple = Color.FromArgb(139, 88, 241), Cyan = Color.FromArgb(98, 233, 246),
            Danger = Color.FromArgb(255, 122, 160), Good = Color.FromArgb(98, 233, 190);
        public static Font Font(float size, bool bold = false) { return Made("Segoe UI", size, bold ? FontStyle.Bold : FontStyle.Regular); }
        public static Font Semibold(float size) { return Made("Segoe UI Semibold", size, FontStyle.Regular); }
        /// `size` in points at 96 dpi. In pixels, so that nothing but Dpi.Scale changes it.
        public static Font Made(string name, float size, FontStyle style) { return new Font(name, size * 96 / 72 * Dpi.Scale, style, GraphicsUnit.Pixel); }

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
        /// Makes what it keeps (fonts) for the present Dpi.Scale.
        public virtual void Rescale() { Invalidate(); }
    }

    /// The launcher's pill buttons: violet-to-purple for the main action, outlined otherwise.
    internal sealed class GlowButton : Painted {
        public bool Primary;
        bool hover, down;
        public GlowButton(string text, bool primary) {
            Text = text; Primary = primary; Cursor = Cursors.Hand; TabStop = true;
            Rescale();
        }
        public override void Rescale() { Font = Theme.Semibold(10.5f); base.Rescale(); }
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
        public Toggle() { Cursor = Cursors.Hand; TabStop = true; }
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
            float gap = 3 * Dpi.Scale, d = r.Height - gap * 2, x = on ? r.Right - d - gap : r.X + gap;
            using (var knob = new SolidBrush(Enabled ? (on ? Color.White : Theme.Muted) : Theme.Line)) g.FillEllipse(knob, x, r.Y + gap, d, d);
        }
    }

    /// One component: its name, what it is for, where it comes from, and a switch or a badge.
    internal sealed class ComponentCard : Painted {
        public readonly Component Item;
        public readonly Toggle Switch = new Toggle();
        public ComponentCard(Component item) {
            Item = item;
            Switch.Checked = item.Selected;
            Switch.Visible = item.Present == null;
            Switch.Changed += (s, e) => { Item.Selected = Switch.Checked; Invalidate(); };
            Controls.Add(Switch);
        }
        protected override void OnResize(EventArgs e) { Switch.Size = new Size(Dpi.Px(46), Dpi.Px(26)); Switch.Location = new Point(Width - Switch.Width - Dpi.Px(18), (Height - Switch.Height) / 2); base.OnResize(e); }
        protected override void OnClick(EventArgs e) { if (Switch.Visible) Switch.Checked = !Switch.Checked; base.OnClick(e); }
        protected override void OnPaint(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            var r = new RectangleF(0.5f, 0.5f, Width - 1, Height - 1);
            using (var path = Theme.Round(r, Dpi.Px(12))) {
                using (var fill = new SolidBrush(Item.Selected ? Color.FromArgb(240, 36, 29, 58) : Color.FromArgb(235, Theme.Card))) g.FillPath(fill, path);
                using (var pen = new Pen(Item.Selected ? Color.FromArgb(160, Theme.Violet) : Theme.Line, 1f)) g.DrawPath(pen, path);
            }
            if (Item.Selected) using (var bar = new LinearGradientBrush(new RectangleF(0, Dpi.Px(10), Dpi.Px(3), Height - Dpi.Px(20)), Theme.Cyan, Theme.Violet, LinearGradientMode.Vertical))
                g.FillRectangle(bar, 0, Dpi.Px(12), Dpi.Px(3), Height - Dpi.Px(24));
            int right = Width - Switch.Width - Dpi.Px(34);
            if (Item.Present != null) using (var f = Theme.Semibold(8.5f)) right = Width - TextRenderer.MeasureText(Item.Present, f).Width - Dpi.Px(50);
            using (var title = Theme.Semibold(10.5f)) TextRenderer.DrawText(g, Item.Title, title, new Rectangle(Dpi.Px(18), Dpi.Px(6), right - Dpi.Px(18), Dpi.Px(21)), Theme.Text, TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
            using (var small = Theme.Font(8.5f)) {
                TextRenderer.DrawText(g, Item.Detail, small, new Rectangle(Dpi.Px(18), Dpi.Px(26), right - Dpi.Px(18), Dpi.Px(17)), Theme.Muted, TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
                string from = Item.Source + (Item.Present == null ? " · " + Mb(Item.Size) : "");
                TextRenderer.DrawText(g, from, small, new Rectangle(Dpi.Px(18), Dpi.Px(42), right - Dpi.Px(18), Dpi.Px(18)), Color.FromArgb(130, Theme.Cyan), TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
            }
            if (Item.Present != null) {
                using (var f = Theme.Semibold(8.5f)) {
                    var size = TextRenderer.MeasureText(Item.Present, f);
                    var badge = new RectangleF(Width - size.Width - Dpi.Px(34), (Height - Dpi.Px(26)) / 2f, size.Width + Dpi.Px(18), Dpi.Px(26));
                    using (var path = Theme.Round(badge, badge.Height / 2)) {
                        using (var fill = new SolidBrush(Color.FromArgb(40, Theme.Good))) g.FillPath(fill, path);
                        using (var pen = new Pen(Color.FromArgb(120, Theme.Good))) g.DrawPath(pen, path);
                    }
                    TextRenderer.DrawText(g, Item.Present, f, Rectangle.Round(badge), Theme.Good, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                }
            }
        }
        /// Its texts that are longer than their lines, for the self-test.
        internal System.Collections.Generic.IEnumerable<string> CutOff() {
            using (var title = Theme.Semibold(10.5f)) using (var small = Theme.Font(8.5f)) using (var f = Theme.Semibold(8.5f)) {
                int right = Item.Present != null ? Width - TextRenderer.MeasureText(Item.Present, f).Width - Dpi.Px(50) : Width - Switch.Width - Dpi.Px(34), room = right - Dpi.Px(18);
                if (TextRenderer.MeasureText(Item.Title, title).Width > room) yield return Item.Title;
                if (TextRenderer.MeasureText(Item.Detail, small).Width > room) yield return Item.Detail;
            }
        }
        internal static string Mb(long bytes) { return bytes < (1 << 20) ? "1 MB" : (bytes >> 20) + " MB"; }
    }

    /// A rounded path box: borderless text box and a Browse button.
    internal sealed class PathField : Painted {
        public readonly TextBox Box = new TextBox { BorderStyle = BorderStyle.None, BackColor = Theme.Input, ForeColor = Theme.Text };
        public readonly GlowButton Browse = new GlowButton("Browse", false);
        public string Caption, Note;
        public Color NoteColor = Theme.Muted;
        public PathField(string caption) {
            Caption = caption; Box.Font = Theme.Font(10);
            Controls.Add(Box); Controls.Add(Browse);
            Box.TextChanged += (s, e) => Invalidate();
        }
        protected override void OnResize(EventArgs e) {
            Browse.Size = new Size(Dpi.Px(104), Dpi.Px(38));
            Browse.Location = new Point(Width - Browse.Width, Dpi.Px(26));
            Box.Location = new Point(Dpi.Px(16), Dpi.Px(26) + (Dpi.Px(38) - Box.PreferredHeight) / 2);
            Box.Width = Width - Browse.Width - Dpi.Px(44);
            base.OnResize(e);
        }
        public override void Rescale() { Box.Font = Theme.Font(10); Browse.Rescale(); OnResize(EventArgs.Empty); base.Rescale(); }
        protected override void OnPaint(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            using (var f = Theme.Semibold(9.5f)) TextRenderer.DrawText(g, Caption, f, new Point(0, Dpi.Px(2)), Theme.Text, TextFormatFlags.NoPrefix);
            var r = new RectangleF(0.5f, Dpi.Px(26) + 0.5f, Width - Browse.Width - Dpi.Px(12) - 1, Dpi.Px(38) - 1);
            using (var path = Theme.Round(r, Dpi.Px(10))) {
                using (var fill = new SolidBrush(Theme.Input)) g.FillPath(fill, path);
                using (var pen = new Pen(Box.Focused ? Theme.Violet : Theme.Line)) g.DrawPath(pen, path);
            }
            if (!string.IsNullOrEmpty(Note))
                using (var f = Theme.Font(8.75f)) TextRenderer.DrawText(g, Note, f, new Rectangle(Dpi.Px(2), Dpi.Px(68), Width - Dpi.Px(2), Dpi.Px(22)), NoteColor, TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
        }
    }

    /// A drop-down list in the window's colours, also while it is switched off.
    internal sealed class Choice : ComboBox {
        public Choice() {
            DropDownStyle = ComboBoxStyle.DropDownList; DrawMode = DrawMode.OwnerDrawFixed; FlatStyle = FlatStyle.Flat;
            BackColor = Theme.Input; ForeColor = Theme.Text;
            SetStyle(ControlStyles.UserPaint | ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer, true);
        }
        public void Rescale() { Font = Theme.Font(9.5f); ItemHeight = Dpi.Px(22); Invalidate(); }
        protected override void OnSelectedIndexChanged(EventArgs e) { Invalidate(); base.OnSelectedIndexChanged(e); }
        protected override void OnEnabledChanged(EventArgs e) { Invalidate(); base.OnEnabledChanged(e); }
        protected override void OnGotFocus(EventArgs e) { Invalidate(); base.OnGotFocus(e); }
        protected override void OnLostFocus(EventArgs e) { Invalidate(); base.OnLostFocus(e); }
        protected override void OnPaint(PaintEventArgs e) {
            var g = e.Graphics;
            g.Clear(Theme.Input);
            using (var pen = new Pen(Focused ? Theme.Violet : Theme.Line)) g.DrawRectangle(pen, 0, 0, Width - 1, Height - 1);
            var ink = Enabled ? Theme.Text : Theme.Muted;
            TextRenderer.DrawText(g, SelectedItem?.ToString() ?? "", Font, new Rectangle(Dpi.Px(8), 0, Width - Dpi.Px(38), Height), ink,
                TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine | TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix | TextFormatFlags.NoPadding);
            g.SmoothingMode = SmoothingMode.AntiAlias;
            float x = Width - Dpi.Px(20), y = Height / 2f, a = 4 * Dpi.Scale;
            using (var pen = new Pen(ink, 1.6f * Dpi.Scale)) g.DrawLines(pen, new[] { new PointF(x - a, y - a / 2), new PointF(x, y + a / 2), new PointF(x + a, y - a / 2) });
        }
        protected override void OnDrawItem(DrawItemEventArgs e) {
            if (e.Index < 0) return;
            bool on = (e.State & DrawItemState.Selected) != 0;
            using (var back = new SolidBrush(on ? Theme.Purple : Theme.Input)) e.Graphics.FillRectangle(back, e.Bounds);
            var r = e.Bounds; r.X += Dpi.Px(8); r.Width -= Dpi.Px(8);
            TextRenderer.DrawText(e.Graphics, Items[e.Index].ToString(), Font, r, Theme.Text,
                TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine | TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix | TextFormatFlags.NoPadding);
        }
    }

    /// A cyan-to-violet progress line.
    internal sealed class Meter : Painted {
        double value;
        public double Value { get => value; set { this.value = Math.Max(0, Math.Min(1, value)); Invalidate(); } }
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

    /// Text that wraps, painted over the window's backdrop.
    internal sealed class Words : Painted {
        public Font TextFont;
        readonly float size; readonly bool bold;
        public Color Color = Theme.Muted;
        /// One line, cut with an ellipsis (paths), instead of wrapping.
        public bool SingleLine;
        public Words(string text, float size = 10, bool bold = false, Color? color = null) {
            Text = text; this.size = size; this.bold = bold; Color = color ?? Theme.Muted; Rescale();
        }
        public override void Rescale() { TextFont = bold ? Theme.Semibold(size) : Theme.Font(size); base.Rescale(); }
        TextFormatFlags Flags => TextFormatFlags.NoPrefix | TextFormatFlags.NoPadding |
            (SingleLine ? TextFormatFlags.PathEllipsis | TextFormatFlags.EndEllipsis | TextFormatFlags.SingleLine : TextFormatFlags.WordBreak | TextFormatFlags.TextBoxControl);   // TextBoxControl: a path longer than the line goes on in the next
        /// The size its whole text needs at the width it has, for the self-test.
        internal Size Needed() { return TextRenderer.MeasureText(Text, TextFont, new Size(Math.Max(1, Width), int.MaxValue), SingleLine ? TextFormatFlags.NoPrefix | TextFormatFlags.NoPadding | TextFormatFlags.SingleLine : Flags); }
        protected override void OnTextChanged(EventArgs e) { Invalidate(); base.OnTextChanged(e); }
        protected override void OnPaint(PaintEventArgs e) {
            Theme.Smooth(e.Graphics);
            TextRenderer.DrawText(e.Graphics, Text, TextFont, ClientRectangle, Color, Flags);
        }
    }
}
