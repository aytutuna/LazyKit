using System.Globalization;
using System.Text;
using LazyScan.Core;
using LazyScan.Core.Tests;

var inv = CultureInfo.InvariantCulture;
string F(double v) => v.ToString("R", inv);
string R(DetectedPhotoRegion? r) => r is null ? "null" : $"[{F(r.Center.X)},{F(r.Center.Y)},{F(r.Size.Width)},{F(r.Size.Height)},{F(r.AngleDegrees)}]";
string Fnv(byte[] b) { ulong h = 14695981039346656037UL; foreach (var x in b) { h ^= x; h *= 1099511628211UL; } return h.ToString("x16"); }

var pages = new List<(string, GrayImage)>();
pages.Add(("text", TestPages.TextPage()));
pages.Add(("text+3", TestPages.Turned(TestPages.TextPage(), TestPages.Plus3, 245)));
pages.Add(("text-1.5", TestPages.Turned(TestPages.TextPage(), TestPages.Minus1Point5, 245)));
pages.Add(("text+6.5", TestPages.Turned(TestPages.TextPage(), TestPages.Plus6Point5, 245)));
pages.Add(("text+0.1", TestPages.Turned(TestPages.TextPage(), TestPages.Plus0Point1, 245)));
pages.Add(("sheet-shadow", TestPages.SheetOnBackdrop(TestPages.Plus2, 245, 250, 2, 0x5EE70001)));
pages.Add(("sheet-dark", TestPages.SheetOnBackdrop(TestPages.Minus4, 30, 240, 0, 0x5EE70002)));
pages.Add(("sheet-faint", TestPages.SheetOnBackdrop(TestPages.Plus2, 245, 248, 0, 0x5EE70003)));
pages.Add(("sheet-straight", TestPages.SheetOnBackdrop(TestPages.Straight, 30, 240, 0, 0x5EE70004)));
pages.Add(("dense", TestPages.DenseTextPage()));
pages.Add(("boxed", TestPages.BoxedForm()));
pages.Add(("blank", TestPages.CleanBlank()));
pages.Add(("noisy-blank", TestPages.NoisyBlank()));
pages.Add(("page-number", TestPages.PageNumber()));
var corners = TestPages.Turned(TestPages.TextPage(), TestPages.Plus3, 245);
foreach (var (x, y) in new[] { (6, 6), (834, 6), (6, 1084), (834, 1084) })
    for (int py = y; py < y + 10; py++) for (int px = x; px < x + 10; px++) corners.Pixels[py * corners.Width + px] = 30;
pages.Add(("corner-marks", corners));
var framed = TestPages.TextPage();
for (int x = 0; x < framed.Width; x++) { framed.Pixels[x] = 20; framed.Pixels[(framed.Height - 1) * framed.Width + x] = 20; }
for (int y = 0; y < framed.Height; y++) { framed.Pixels[y * framed.Width] = 20; framed.Pixels[y * framed.Width + framed.Width - 1] = 20; }
pages.Add(("framed", framed));
var pic = TestPages.TextPage();
for (int y = 280; y < 820; y++) for (int x = 205; x < 645; x++) { bool p = y >= 300 && y < 800 && x >= 225 && x < 625; pic.Pixels[y * pic.Width + x] = p ? (byte)60 : (byte)245; }
pages.Add(("picture-on-text", pic));
var beside = TestPages.SheetOnBackdrop(TestPages.Straight, 30, 240, 0, 0x5EE70005);
for (int y = 100; y < 300; y++) for (int x = 740; x < 840; x++) beside.Pixels[y * beside.Width + x] = 240;
pages.Add(("card-beside", beside));
var strip = TestPages.SheetOnBackdrop(TestPages.Straight, 30, 240, 0, 0x5EE70005);
for (int y = 100; y < 250; y++) for (int x = 760; x < 770; x++) strip.Pixels[y * strip.Width + x] = 240;
pages.Add(("strip-beside", strip));
var card = GrayImage.Filled(850, 1100, 30);
for (int y = 400; y < 700; y++) for (int x = 300; x < 500; x++) card.Pixels[y * 850 + x] = 240;
pages.Add(("card-small", card));
var side = GrayImage.Luma(TestPages.Turned(TestPages.TextPage(), TestPages.Plus2, 245).ToRgba().RotatedQuarterTurns(1));
pages.Add(("text-sideways", side));

string Plan(GeometryPlan? p) => p is null ? "null" :
    $"{{\"action\":\"{p.Action}\",\"angle\":{F(p.AngleDegrees)},\"basis\":\"{p.Basis}\",\"page\":{R(p.Page)},\"canvas\":[{F(p.Canvas.Width)},{F(p.Canvas.Height)}]}}";

var sb = new StringBuilder("{\n  \"about\": \"Lazy Scan's synthetic pages through its C# DocumentGeometry (LazyScan b31c82fd). Made by tools/scan-vectors/geometry; correct_300 runs correct() at 300 dpi on the pages enlarged three times.\",\n");
for (int i = 0; i < pages.Count; i++)
{
    var (name, g) = pages[i];
    var s = DocumentGeometry.FindPage(g);
    var t = DocumentGeometry.EstimateTextLayout(g);
    sb.Append($"  \"{name}\": {{\n");
    sb.Append($"    \"page\": {R(s.Page)},\n");
    sb.Append($"    \"search\": {{\"rejection\":\"{s.Rejection}\",\"candidate\":{R(s.Candidate)},\"area\":{F(s.AreaFraction)},\"fill\":{F(s.Fill)},\"marks\":{s.OutsideMarks},\"touches\":{(s.TouchesBorder ? "true" : "false")},\"hull\":{s.Hull.Count}}},\n");
    sb.Append($"    \"text\": {{\"axis\":\"{t.Axis}\",\"skew\":{F(t.SkewDegrees)},\"confidence\":{F(t.Confidence)},\"points\":{t.InkPoints}}},\n");
    sb.Append($"    \"plan_tt\": {Plan(DocumentGeometry.Plan(g, true, true))},\n");
    sb.Append($"    \"plan_tf\": {Plan(DocumentGeometry.Plan(g, true, false))},\n");
    sb.Append($"    \"plan_ft\": {Plan(DocumentGeometry.Plan(g, false, true))},\n");
    var c = DocumentGeometry.Correct(g.ToRgba(), 100, true, true);
    sb.Append(c is null ? "    \"correct\": null\n" : $"    \"correct\": {{\"size\":[{c.Image.Width},{c.Image.Height}],\"sum\":\"{Fnv(c.Image.Pixels)}\",\"region\":{R(c.Region)},\"cropped\":{(c.Geometry.Cropped ? "true" : "false")}}}\n");
    sb.Append("  },\n");
}
var c300 = new List<string>();
foreach (var name in new[] { "text+3", "sheet-dark", "sheet-shadow" })
{
    var big = TestPages.Enlarged(pages.First(p => p.Item1 == name).Item2, 3);
    var r = DocumentGeometry.Correct(big, 300, true, true);
    c300.Add(r is null ? $"    \"{name}\": null" : $"    \"{name}\": {{\"size\":[{r.Image.Width},{r.Image.Height}],\"sum\":\"{Fnv(r.Image.Pixels)}\",\"region\":{R(r.Region)},\"angle\":{F(r.Geometry.AngleDegrees)},\"cropped\":{(r.Geometry.Cropped ? "true" : "false")}}}");
}
sb.Append("  \"correct_300\": {\n").Append(string.Join(",\n", c300)).Append("\n  }\n}\n");
Console.Write(sb.ToString());
