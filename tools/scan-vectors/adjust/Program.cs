using System.Globalization;
using System.Text;
using LazyScan.Core;

var inv = CultureInfo.InvariantCulture;
string F(double v) => v.ToString("R", inv);
string Fnv(byte[] b) { uint h = 2166136261; foreach (var x in b) { h ^= x; h *= 16777619; } return h.ToString("x8"); }

// Page recipes, also written out in the Rust test that reads the file.
RgbaImage Fixture(int w, int h)
{
    var p = new byte[w * h * 4];
    for (int y = 0; y < h; y++)
        for (int x = 0; x < w; x++)
        {
            int i = (y * w + x) * 4;
            p[i] = (byte)((x * 37 + y * 11) % 256);
            p[i + 1] = (byte)(((x / 4 + y / 4) % 2 == 0) ? 40 + (x * 3) % 160 : 220 - (y * 5) % 120);
            p[i + 2] = (byte)((x * y + 3 * x + 7 * y) % 256);
            p[i + 3] = 255;
        }
    return new RgbaImage(w, h, p);
}

// A pale page with darker bands, a faded tint and black marks of 1, 2, 3 and 5 pixels, 4 and 8 pixels apart.
RgbaImage Marks(int w, int h)
{
    var p = new byte[w * h * 4];
    for (int y = 0; y < h; y++)
        for (int x = 0; x < w; x++)
        {
            int i = (y * w + x) * 4;
            int v = 190 + (x * 2 + y) % 50;
            p[i] = (byte)Math.Min(255, v + 12);
            p[i + 1] = (byte)v;
            p[i + 2] = (byte)Math.Max(0, v - 30);
            p[i + 3] = 255;
        }
    void Mark(int x0, int y0, int s)
    {
        for (int y = y0; y < y0 + s; y++)
            for (int x = x0; x < x0 + s; x++)
            {
                int i = (y * w + x) * 4;
                p[i] = 5; p[i + 1] = 5; p[i + 2] = 5;
            }
    }
    int[] sizes = [1, 2, 3, 5];
    for (int k = 0; k < sizes.Length; k++)
        for (int j = 0; j < 6; j++) Mark(10 + j * 16, 10 + k * 14, sizes[k]);
    for (int y = 70; y < 76; y++)
        for (int x = 20; x < 130; x++) { int i = (y * w + x) * 4; p[i] = 8; p[i + 1] = 8; p[i + 2] = 8; }
    return new RgbaImage(w, h, p);
}

var pages = new Dictionary<string, RgbaImage> { ["fixture"] = Fixture(120, 90), ["marks"] = Marks(150, 100), ["wide"] = Fixture(700, 40) };

AdjustmentSettings S(Action<AdjustmentSettings>? set = null) { var s = new AdjustmentSettings(); set?.Invoke(s); return s; }
var cases = new List<(string Name, string Page, AdjustmentSettings Settings, ColorMode Mode, int Dpi)>
{
    ("identity", "fixture", S(), ColorMode.Color, 300),
    ("gray", "fixture", S(), ColorMode.Grayscale, 300),
    ("bw", "fixture", S(), ColorMode.BlackWhite, 300),
    ("bw 0.3", "fixture", S(s => s.BlackWhiteThreshold = 0.3), ColorMode.BlackWhite, 300),
    ("brightness up", "fixture", S(s => s.Brightness = 0.4), ColorMode.Color, 300),
    ("brightness down", "fixture", S(s => s.Brightness = -0.7), ColorMode.Color, 300),
    ("contrast", "fixture", S(s => s.Contrast = 1.6), ColorMode.Color, 300),
    ("saturation", "fixture", S(s => s.Saturation = 0.3), ColorMode.Color, 300),
    ("all three", "fixture", S(s => { s.Brightness = 0.2; s.Contrast = 0.7; s.Saturation = 1.5; }), ColorMode.Color, 300),
    ("auto levels", "marks", S(s => s.AutoEnhance = true), ColorMode.Color, 300),
    ("sharpen", "fixture", S(s => s.Sharpness = 1.2), ColorMode.Color, 300),
    ("soften", "fixture", S(s => s.Sharpness = -1), ColorMode.Color, 300),
    ("soften most", "fixture", S(s => s.Sharpness = -2), ColorMode.Color, 300),
    ("descreen 300", "fixture", S(s => s.Descreen = true), ColorMode.Color, 300),
    ("descreen 600", "fixture", S(s => s.Descreen = true), ColorMode.Color, 600),
    ("faded colors", "marks", S(s => s.RestoreFadedColors = true), ColorMode.Color, 300),
    ("faded colors gray", "marks", S(s => s.RestoreFadedColors = true), ColorMode.Grayscale, 300),
    ("specks kept", "marks", S(), ColorMode.BlackWhite, 300),
    ("specks removed", "marks", S(s => s.RemoveSpecks = true), ColorMode.BlackWhite, 300),
    ("specks removed 600", "marks", S(s => s.RemoveSpecks = true), ColorMode.BlackWhite, 600),
    ("everything", "marks", S(s => { s.AutoEnhance = true; s.Brightness = 0.1; s.Contrast = 1.2; s.Saturation = 0.8; s.Sharpness = 0.8; s.Descreen = true; s.RestoreFadedColors = true; s.RemoveSpecks = true; }), ColorMode.Color, 300),
    ("everything bw", "marks", S(s => { s.AutoEnhance = true; s.Brightness = -0.1; s.Contrast = 1.3; s.Sharpness = -0.6; s.RemoveSpecks = true; s.BlackWhiteThreshold = 0.45; }), ColorMode.BlackWhite, 300),
    ("wide soften", "wide", S(s => s.Sharpness = -1.5), ColorMode.Color, 300),
};

var sb = new StringBuilder("{\n  \"about\": \"Lazy Scan's C# ImagePipeline.Apply on drawn pages (LazyScan c473acc7). Made by tools/scan-vectors/adjust. Pages: fixture is the warp.json recipe at 120 x 90, wide the same at 700 x 40, marks a pale tinted page 150 x 100 with black marks (recipe in rust/lazy-scan-ffi/tests/page.rs). fnv is FNV-1a 32 over the RGBA bytes; identity means Apply returned its input.\",\n  \"pages\": {\n");
sb.Append(string.Join(",\n", pages.Select(p => $"    \"{p.Key}\": \"{Fnv(p.Value.Pixels)}\"")));
sb.Append("\n  },\n  \"cases\": [\n");
var lines = new List<string>();
foreach (var (name, page, s, mode, dpi) in cases)
{
    var src = pages[page];
    var o = ImagePipeline.Apply(s, src, mode, dpi);
    bool same = ReferenceEquals(o, src);
    lines.Add($"    {{\"name\":\"{name}\",\"page\":\"{page}\",\"dpi\":{dpi},\"mode\":\"{mode}\",\"settings\":{{\"autoEnhance\":{(s.AutoEnhance ? "true" : "false")},\"brightness\":{F(s.Brightness)},\"contrast\":{F(s.Contrast)},\"saturation\":{F(s.Saturation)},\"sharpness\":{F(s.Sharpness)},\"descreen\":{(s.Descreen ? "true" : "false")},\"restoreFadedColors\":{(s.RestoreFadedColors ? "true" : "false")},\"blackWhiteThreshold\":{F(s.BlackWhiteThreshold)},\"removeSpecks\":{(s.RemoveSpecks ? "true" : "false")}}},\"identity\":{(same ? "true" : "false")},\"fnv\":\"{Fnv(o.Pixels)}\"}}");
}
sb.Append(string.Join(",\n", lines));
sb.Append("\n  ]\n}\n");
Console.Out.Write(sb.ToString());
