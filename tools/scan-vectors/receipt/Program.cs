using System.Globalization;
using System.Reflection;
using System.Text;
using LazyScan.Core;
using LazyScan.Core.Tests;

var inv = CultureInfo.InvariantCulture;
string F(double v) => v.ToString("R", inv);
string Fnv(byte[] b) { ulong h = 14695981039346656037UL; foreach (var x in b) { h ^= x; h *= 1099511628211UL; } return h.ToString("x16"); }
string S(string? s) => s is null ? "null" : "\"" + string.Concat(s.Select(c => c switch { '\\' => "\\\\", '"' => "\\\"", '\n' => "\\n", < ' ' => $"\\u{(int)c:x4}", _ => c.ToString() })) + "\"";
string Img(RgbaImage? i) => i is null ? "null" : $"[{i.Width},{i.Height},\"{Fnv(i.Pixels)}\"]";
string Rr(ReceiptRegion r) => $"[{F(r.Region.Center.X)},{F(r.Region.Center.Y)},{F(r.Region.Size.Width)},{F(r.Region.Size.Height)},{F(r.Region.AngleDegrees)},\"{r.Basis}\"]";
string D(DocumentDate? d) => d is { } x ? $"\"{x}\"" : "null";

const byte Ink = 153;
const int Paper = 237, Lid = 245;
TestPages.Placed Left(int paper = Paper) => new(TestPages.Receipt(300, 800, paper, Ink, 40, 0xC0FFEE01), 220, 585, TestPages.Plus3);
TestPages.Placed Right(int paper = Paper) => new(TestPages.Receipt(300, 800, paper, Ink, 40, 0xC0FFEE02), 630, 585, TestPages.Minus3);
TestPages.Placed Plain(int w, int h, int paper, int lines, uint seed, int cx, int cy, int gap = 0) =>
    new(TestPages.Receipt(w, h, paper, Ink, lines, seed, gap), cx, cy, TestPages.Straight);

var beds = new List<(string Name, GrayImage Bed, ReceiptDetectorOptions[] Options)>();
var plain = new ReceiptDetectorOptions();
var single = new ReceiptDetectorOptions { SingleReceipt = true };
var one = new ReceiptDetectorOptions { MaxReceipts = 1 };
beds.Add(("two", TestPages.ReceiptBed(Lid, 0xBED00001, Left(), Right()), [plain, single, one]));
beds.Add(("light_paper", TestPages.ReceiptBed(Lid, 0xBED00002, Left(Lid), Right(Lid)), [plain]));
beds.Add(("long", TestPages.ReceiptBed(200, 0xBED00003, Plain(200, 1100, 240, 58, 0xC0FFEE03, 425, 585)), [plain]));
beds.Add(("far_prices", TestPages.ReceiptBed(Lid, 0xBED00004, Plain(300, 700, Lid, 30, 0xC0FFEE04, 300, 500, 120)), [plain]));
beds.Add(("close", TestPages.ReceiptBed(Lid, 0xBED00008, Plain(300, 800, Paper, 40, 0xC0FFEE08, 270, 585), Plain(300, 800, Paper, 40, 0xC0FFEE09, 585, 585)), [plain]));
beds.Add(("two_blocks", TestPages.ReceiptBed(Lid, 0xBED00005, Plain(300, 300, Lid, 14, 0xC0FFEE05, 300, 250), Plain(300, 300, Lid, 14, 0xC0FFEE06, 300, 700)), [plain, single, one]));
beds.Add(("empty", TestPages.ReceiptBed(Lid, 0xBED00006), [plain]));
beds.Add(("scrap", TestPages.ReceiptBed(Lid, 0xBED00007, Plain(80, 60, Paper, 2, 0xC0FFEE07, 400, 400)), [plain]));
// Many small receipts: more than twelve cannot be taken.
var many = new List<TestPages.Placed>();
for (int row = 0; row < 3; row++)
    for (int col = 0; col < 5; col++)
        many.Add(Plain(110, 160, Paper, 7, (uint)(0xC0FFEF00 + row * 5 + col), 80 + col * 160, 120 + row * 340));
beds.Add(("many", TestPages.ReceiptBed(Lid, 0xBED00009, many.ToArray()), [plain, new ReceiptDetectorOptions { MaxReceipts = 3 }]));

var sb = new StringBuilder("{\n  \"about\": \"Lazy Scan's receipt beds, faded receipt and date table through its C# ReceiptDetector, ReceiptEnhancer and ReceiptDateExtractor (LazyScan b31c82fd). Made by tools/scan-vectors/receipt; images are FNV-1a sums of RGBA bytes.\",\n  \"beds\": {\n");
for (int i = 0; i < beds.Count; i++)
{
    var (name, bed, optionSets) = beds[i];
    sb.Append($"    \"{name}\": {{\"checksum\":{TestPages.Checksum(bed)},\"runs\":[");
    sb.Append(string.Join(",", optionSets.Select(o =>
    {
        var (found, left) = ReceiptDetector.FindCounting(bed, o);
        return $"{{\"max\":{o.MaxReceipts},\"single\":{(o.SingleReceipt ? "true" : "false")},\"left_out\":{left},\"found\":[{string.Join(",", found.Select(Rr))}]}}";
    })));
    sb.Append(i + 1 < beds.Count ? "]},\n" : "]}\n");
}
sb.Append("  },\n  \"scans\": {\n");
var scanItems = new List<string>();
foreach (var (name, bed, dpi) in new[] { ("two", beds[0].Bed, 300), ("light_paper", beds[1].Bed, 300), ("long", beds[2].Bed, 300), ("two_100", beds[0].Bed, 100) })
{
    int factor = dpi == 300 ? 3 : 1;
    var scan = factor == 1 ? bed.ToRgba() : TestPages.Enlarged(bed, factor);
    var found = ReceiptDetector.Find(scan, dpi);
    var cuts = found.Select(f => ReceiptDetector.Extract(scan, f.Region)).ToList();
    var enhanced = found.Select(f => ReceiptDetector.ExtractEnhanced(scan, f.Region, dpi)).ToList();
    scanItems.Add($"    \"{name}\": {{\"dpi\":{dpi},\"found\":[{string.Join(",", found.Select(Rr))}],\"cuts\":[{string.Join(",", cuts.Select(Img))}],\"enhanced\":[{string.Join(",", enhanced.Select(Img))}]," +
                  $"\"stack\":{(cuts.Count > 1 ? Img(Receipts.Stack(cuts!)) : "null")}}}");
}
sb.Append(string.Join(",\n", scanItems));
sb.Append("\n  },\n  \"enhance\": {\n");
var faded = (RgbaImage)typeof(ReceiptTests).GetMethod("FadedReceipt", BindingFlags.NonPublic | BindingFlags.Static)!.Invoke(null, [null])!;
var little = RgbaImage.Filled(300, 400, 236, 236, 236);
for (int y = 200; y < 206; y++) for (int x = 40; x < 140; x++) { int i = (y * 300 + x) * 4; little.Pixels[i] = little.Pixels[i + 1] = little.Pixels[i + 2] = 150; }
var logo = RgbaImage.Filled(300, 400, 236, 236, 236);
for (int y = 50; y < 150; y++) for (int x = 100; x < 200; x++) { int i = (y * 300 + x) * 4; logo.Pixels[i] = logo.Pixels[i + 1] = logo.Pixels[i + 2] = 30; }
sb.Append($"    \"faded\": {{\"input\":\"{Fnv(faded.Pixels)}\",\"out100\":{Img(ReceiptEnhancer.Enhance(faded, 100))},\"out300\":{Img(ReceiptEnhancer.Enhance(faded, 300))}}},\n");
sb.Append($"    \"little\": {Img(ReceiptEnhancer.Enhance(little, 100))},\n");
sb.Append($"    \"logo\": {Img(ReceiptEnhancer.Enhance(logo, 100))}\n  }},\n");

var today = new DocumentDate(2026, 10, 19);
sb.Append("  \"dates\": [\n");
var cases = new List<(string[] Lines, bool DayFirst, bool YearFirst)>();
foreach (var c in ReceiptDateCases.All) { cases.Add((c.Lines, c.DayFirst, false)); cases.Add((c.Lines, c.DayFirst, true)); }
string[] probes =
[
    "12/03/2025", "31/12/25", "26/03/20", "26.03.20", "20/03/26", "12/03/2569", "2569-03-12", "２０２６年３月１２日", "１２／０３／２０２６",
    "١٢/٠٣/٢٠٢٦", "令和8年3月12日", "令和元年5月1日", "平成30年1月5日", "20.10.2026", "21.10.2026", "19.10.2016", "18.10.2016", "29.02.2024",
    "29.02.2026", "Printed 01.09.2026\nTarih: 14.09.2026", "Valid until 2026-10-18\n2026-10-02 18:03", "EXP 10/03/2026",
    "TABLE 4 SAT 18 APR 2026 10:41", "Till 2 Sun Mar 15, 2026", "Sat 4 may 7 2026", "1.1.2026.5", "12.03.2026,5", "5/6/2026 7/8/2026",
    "Date 2026-02-30\n2026-02-28", "12 de Marzo de 2026", "12 .03. 2026", "2026 年 3 月 12 日", "", "   ", "date", "2026-03-12 2026-03-13",
    "Datum 12.03.2026 Gültig bis 12.04.2026", "12-MAR-26 07:55", "dec 31 2025", "Dec. 3 2025", "3 Dec 25", "12/03/26 12/03/2026",
];
foreach (var p in probes) { cases.Add((p.Split('\n'), true, false)); cases.Add((p.Split('\n'), false, false)); cases.Add((p.Split('\n'), false, true)); }
sb.Append(string.Join(",\n", cases.Select(c =>
    $"    {{\"lines\":[{string.Join(",", c.Lines.Select(S))}],\"day_first\":{(c.DayFirst ? "true" : "false")},\"year_first\":{(c.YearFirst ? "true" : "false")},\"got\":{D(ReceiptDateExtractor.FindDate(c.Lines, today, c.DayFirst, c.YearFirst))}}}")));
sb.Append("\n  ],\n  \"dates_in\": [\n");
var lines = probes.SelectMany(p => p.Split('\n')).Distinct().ToList();
var inItems = new List<string>();
foreach (var line in lines)
    foreach (var (df, yf) in new[] { (true, false), (false, false), (false, true) })
    {
        var folded = ReceiptDateExtractor.Fold(line);
        var dates = ReceiptDateExtractor.DatesIn(folded, df, yf, today.AddingYears(-10).DayNumber, today.DayNumber + 1);
        inItems.Add($"    {{\"line\":{S(line)},\"folded\":{S(folded)},\"day_first\":{(df ? "true" : "false")},\"year_first\":{(yf ? "true" : "false")},\"dates\":[{string.Join(",", dates.Select(d => $"\"{d}\""))}]}}");
    }
sb.Append(string.Join(",\n", inItems));
sb.Append("\n  ],\n  \"fold\": [\n");
string[] folds = ["TARİH 12 Mart 2026 Perşembe", "12. März 2026", "1 février août Eylül Aralık", "12 Mai", "2026年3月12日", "１２／０３．２０２６", "٢٠٢٦ ۱۲",
    "a b c d　e\tf", "ÀÉÎÕÜ ñ Ç ğ ı İ", "é", "ABC xyz 123", "ＡＢＣ"];
sb.Append(string.Join(",\n", folds.Select(f => $"    [{S(f)},{S(ReceiptDateExtractor.Fold(f))}]")));
sb.Append("\n  ],\n  \"patterns\": {\n");
var shorts = new[] { "dd.MM.yyyy", "d/M/yyyy", "M/d/yyyy", "yyyy-MM-dd", "yy/MM/dd", "" }
    .Select(p => $"[{S(p)},{(ReceiptDateExtractor.PrefersDayFirst(p) ? "true" : "false")},{(ReceiptDateExtractor.PrefersYearFirst(p) ? "true" : "false")}]");
sb.Append($"    \"short_dates\": [{string.Join(",", shorts)}],\n");
sb.Append($"    \"months\": {S(ReceiptDateExtractor.MonthAlternation)}\n  }},\n");
string[] parses = ["2026-11-03", " 2024-02-29 ", "", "2026-02-30", "2026-13-01", "2026-1-3", "03.11.2026", "0000-01-01", "9999-12-31"];
sb.Append($"  \"parse\": [{string.Join(",", parses.Select(p => $"[{S(p)},{D(Receipts.ParseDate(p))}]"))}]\n}}\n");
Console.Out.Write(sb.ToString());
