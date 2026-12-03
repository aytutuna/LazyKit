using System.Globalization;
using System.Text;
using LazyScan.Core;

var inv = CultureInfo.InvariantCulture;
string Fnv(byte[] b) { uint h = 2166136261; foreach (var x in b) { h ^= x; h *= 16777619; } return h.ToString("x8", inv); }

// Page recipes, also written out in the Rust test that reads the file.
RgbaImage Shadowed(int w, int h, bool stamp, bool picture)
{
    var p = new byte[w * h * 4];
    for (int y = 0; y < h; y++)
        for (int x = 0; x < w; x++)
        {
            var c = (232, 226, 212);
            if (x >= 24 && x < w - 24 && y >= 70 && y < h - 30 && (y - 70) % 12 < 3 && (x - 24) / 18 % 5 != 4) c = (40, 38, 44);
            if (stamp && x >= 150 && x < 200 && y >= 24 && y < 52) c = (196, 48, 44);
            if (picture && x >= 40 && x < 140 && y >= 200 && y < 290) c = (70, 74, 80);
            int s = 255 - 130 * x / (w - 1) - 30 * y / (h - 1);
            int i = (y * w + x) * 4;
            p[i] = (byte)((c.Item1 * s + 127) / 255);
            p[i + 1] = (byte)((c.Item2 * s + 127) / 255);
            p[i + 2] = (byte)((c.Item3 * s + 127) / 255);
            p[i + 3] = 255;
        }
    return new RgbaImage(w, h, p);
}

RgbaImage Solid(int w, int h, byte r, byte g, byte b)
{
    var p = new byte[w * h * 4];
    for (int i = 0; i < p.Length; i += 4) { p[i] = r; p[i + 1] = g; p[i + 2] = b; p[i + 3] = 255; }
    return new RgbaImage(w, h, p);
}

// A dark page with one paper-colored block, so most of the background has no paper to take a mean from.
RgbaImage Island(int w, int h)
{
    var img = Solid(w, h, 20, 22, 24);
    for (int y = h / 2; y < h / 2 + 6; y++)
        for (int x = w / 3; x < w / 3 + 9; x++)
        {
            int i = (y * w + x) * 4;
            img.Pixels[i] = 235; img.Pixels[i + 1] = 230; img.Pixels[i + 2] = 215;
        }
    return img;
}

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

// A pale page with darker bands, a faded tint and black marks of 1, 2, 3 and 5 pixels.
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

// name, spec as written into the file, page
var pages = new (string Name, string Spec, RgbaImage Image)[]
{
    ("shadowed", "{\"kind\":\"shadowed\",\"width\":240,\"height\":320,\"stamp\":true,\"picture\":false}", Shadowed(240, 320, true, false)),
    ("shadowed-picture", "{\"kind\":\"shadowed\",\"width\":240,\"height\":320,\"stamp\":true,\"picture\":true}", Shadowed(240, 320, true, true)),
    ("shadowed-odd", "{\"kind\":\"shadowed\",\"width\":251,\"height\":333,\"stamp\":false,\"picture\":true}", Shadowed(251, 333, false, true)),
    ("blank", "{\"kind\":\"solid\",\"width\":100,\"height\":60,\"rgb\":[230,226,210]}", Solid(100, 60, 230, 226, 210)),
    ("black", "{\"kind\":\"solid\",\"width\":64,\"height\":48,\"rgb\":[20,22,24]}", Solid(64, 48, 20, 22, 24)),
    ("island", "{\"kind\":\"island\",\"width\":300,\"height\":200}", Island(300, 200)),
    ("fixture", "{\"kind\":\"fixture\",\"width\":120,\"height\":90}", Fixture(120, 90)),
    ("marks", "{\"kind\":\"marks\",\"width\":150,\"height\":100}", Marks(150, 100)),
    ("thin", "{\"kind\":\"fixture\",\"width\":700,\"height\":3}", Fixture(700, 3)),
    ("pixel", "{\"kind\":\"solid\",\"width\":1,\"height\":1,\"rgb\":[240,240,240]}", Solid(1, 1, 240, 240, 240)),
};

var runs = new (string Page, int Dpi)[]
{
    ("shadowed", 300), ("shadowed", 200), ("shadowed", 100), ("shadowed", 600), ("shadowed", 72), ("shadowed", 1),
    ("shadowed-picture", 300), ("shadowed-picture", 150),
    ("shadowed-odd", 300), ("shadowed-odd", 137),
    ("blank", 200), ("black", 300), ("black", 100), ("island", 300), ("island", 600), ("island", 150),
    ("fixture", 300), ("fixture", 90), ("marks", 300), ("marks", 120), ("thin", 300), ("thin", 100), ("pixel", 300),
};

var sb = new StringBuilder("{\n  \"about\": \"Lazy Scan's C# TextSplit.Split on drawn pages (LazyScan ab71682a). Made by tools/scan-vectors/textsplit. Pages are recipes the Rust test redraws: shadowed is the enhancer.json page, fixture and marks are the adjust.json pages, island a dark page of 20, 22, 24 with a 9 x 6 block of 235, 230, 215 at (width / 3, height / 2). fnv is FNV-1a 32; mask and background are over the packed mask bytes and the RGBA background.\",\n  \"pages\": {\n");
sb.Append(string.Join(",\n", pages.Select(p => $"    \"{p.Name}\": {{\"spec\":{p.Spec},\"fnv\":\"{Fnv(p.Image.Pixels)}\"}}")));
sb.Append("\n  },\n  \"cases\": [\n");
var lines = new List<string>();
foreach (var (page, dpi) in runs)
{
    var s = TextSplit.Split(pages.First(p => p.Name == page).Image, dpi);
    int black = 0;
    for (int y = 0; y < s.Height; y++)
        for (int x = 0; x < s.Width; x++)
            if (Bilevel.IsBlack(s.Mask, s.Width, x, y)) black++;
    lines.Add($"    {{\"page\":\"{page}\",\"dpi\":{dpi},\"width\":{s.Width},\"height\":{s.Height},\"ink\":{black},\"mask\":\"{Fnv(s.Mask)}\",\"backgroundWidth\":{s.Background.Width},\"backgroundHeight\":{s.Background.Height},\"background\":\"{Fnv(s.Background.Pixels)}\"}}");
}
sb.Append(string.Join(",\n", lines));
sb.Append("\n  ]\n}\n");
Console.Out.Write(sb.ToString());
