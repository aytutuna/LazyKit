using System.Globalization;
using System.Text;
using LazyScan.Core;

var inv = CultureInfo.InvariantCulture;
string F(double v) => v.ToString("R", inv);
string R(DetectedPhotoRegion r) => $"[{F(r.Center.X)},{F(r.Center.Y)},{F(r.Size.Width)},{F(r.Size.Height)},{F(r.AngleDegrees)}]";
ulong Fnv(byte[] b) { ulong h = 14695981039346656037UL; foreach (var x in b) { h ^= x; h *= 1099511628211UL; } return h; }

RgbaImage Bed(IEnumerable<(double cx, double cy, double w, double h, double a, double r, double g, double b)> photos, int width = 1275, int height = 1650)
{
    byte bg = (byte)Math.Round(0.96 * 255);
    var image = RgbaImage.Filled(width, height, bg, bg, bg);
    foreach (var p in photos)
    {
        double angle = p.a * Math.PI / 180, cos = Math.Cos(angle), sin = Math.Sin(angle);
        double hw = p.w / 2, hh = p.h / 2;
        byte r = (byte)Math.Round(p.r * 255), g = (byte)Math.Round(p.g * 255), b = (byte)Math.Round(p.b * 255);
        double hd = Math.Sqrt(hw * hw + hh * hh);
        int minX = Math.Max(0, (int)(p.cx - hd)), maxX = Math.Min(width - 1, (int)Math.Ceiling(p.cx + hd));
        int minY = Math.Max(0, (int)(p.cy - hd)), maxY = Math.Min(height - 1, (int)Math.Ceiling(p.cy + hd));
        for (int py = minY; py <= maxY; py++)
            for (int px = minX; px <= maxX; px++)
            {
                double dx = px + 0.5 - p.cx, dy = py + 0.5 - p.cy;
                double lx = dx * cos + dy * sin, ly = -dx * sin + dy * cos;
                if (Math.Abs(lx) > hw || Math.Abs(ly) > hh) continue;
                int pi = (py * width + px) * 4;
                image.Pixels[pi] = r; image.Pixels[pi + 1] = g; image.Pixels[pi + 2] = b;
            }
    }
    return image;
}

var scenes = new Dictionary<string, (RgbaImage img, int dpi)>
{
    ["three"] = (Bed([(300, 350, 450, 300, -15, 0.80, 0.12, 0.12), (900, 400, 350, 350, 0, 0.10, 0.25, 0.80), (550, 1150, 500, 350, 20, 0.10, 0.60, 0.18)]), 150),
    ["single"] = (Bed([(637, 825, 600, 420, 10, 0.85, 0.55, 0.10)]), 150),
    ["empty"] = (Bed([]), 150),
    ["scrap"] = (Bed([(300, 350, 450, 300, -15, 0.80, 0.12, 0.12), (900, 1300, 100, 100, 0, 0.20, 0.15, 0.75)]), 150),
    ["exact"] = (Bed([(600, 700, 400, 300, 0, 0.80, 0.12, 0.12)]), 150),
    ["border"] = (Bed([(600, 700, 432, 332, 0, 1, 1, 1), (600, 700, 400, 300, 0, 0.15, 0.20, 0.35)]), 150),
    ["gap"] = (Bed([(400, 600, 400, 300, 0, 0.80, 0.12, 0.12), (812, 600, 400, 300, 0, 0.10, 0.25, 0.80)]), 150),
    ["tilted"] = (Bed([(640, 800, 420, 300, 20, 0.80, 0.12, 0.12)]), 150),
};
var sb = new StringBuilder("{\n  \"about\": \"The flatbed scenes of Lazy Scan's PhotoDetectorTests through its C# PhotoDetector (LazyScan b31c82fd). Made by tools/scan-vectors/photo.\",\n  \"detect\": {\n");
int n = 0;
foreach (var (name, (img, dpi)) in scenes)
{
    var regions = PhotoDetector.DetectRegions(img, dpi);
    sb.Append($"    \"{name}\": [{string.Join(",", regions.Select(R))}]");
    sb.Append(++n < scenes.Count ? ",\n" : "\n");
}
sb.Append("  },\n  \"detect_inset\": {\n");
var inset = PhotoDetector.DetectRegions(scenes["three"].img, 150, new PhotoDetectorOptions { EdgeInsetPixels = 4, MaxPhotoCount = 2 });
sb.Append($"    \"three\": [{string.Join(",", inset.Select(R))}]\n");
sb.Append("  },\n  \"extract\": {\n");
var three = scenes["three"].img;
var regs = PhotoDetector.DetectRegions(three, 150);
var items = new List<string>();
for (int i = 0; i < regs.Count; i++)
{
    var up = PhotoDetector.ExtractPhoto(three, regs[i], true)!;
    var box = PhotoDetector.ExtractPhoto(three, regs[i], false)!;
    items.Add($"    \"{i}\": {{\"upright\": [{up.Width},{up.Height},\"{Fnv(up.Pixels):x16}\"], \"box\": [{box.Width},{box.Height},\"{Fnv(box.Pixels):x16}\"]}}");
}
sb.Append(string.Join(",\n", items)).Append("\n  },\n  \"refine\": {\n");
var one = Bed([(600, 700, 400, 300, 0, 0.8, 0.12, 0.12)]);
var tilt = scenes["tilted"].img; var gap = scenes["gap"].img;
double bgl = 245 / 255.0;
string Ref(RgbaImage img, DetectedPhotoRegion r) { var x = PhotoDetector.RefineRegion(r, img, bgl); return x == null ? "null" : R(x); }
sb.Append($"    \"loose\": {Ref(one, new DetectedPhotoRegion(new PointD(606, 694), new SizeD(430, 330), 0))},\n");
sb.Append($"    \"tight\": {Ref(one, new DetectedPhotoRegion(new PointD(597, 703), new SizeD(380, 284), 0))},\n");
sb.Append($"    \"rotated\": {Ref(tilt, new DetectedPhotoRegion(new PointD(652, 790), new SizeD(450, 330), 20))},\n");
sb.Append($"    \"gap\": {Ref(gap, new DetectedPhotoRegion(new PointD(404, 600), new SizeD(412, 320), 0))},\n");
sb.Append($"    \"background\": {Ref(scenes["empty"].img, new DetectedPhotoRegion(new PointD(600, 700), new SizeD(400, 300), 0))}\n  }}\n}}\n");
Console.Write(sb.ToString());
