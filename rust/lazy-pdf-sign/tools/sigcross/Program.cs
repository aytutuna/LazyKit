using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using LazyPDF.Core;

// gen <basedir> <outdir> <pfx>: the files the C# engine signs. verify <dir>: one line per signature, as the Rust test writes them.
var mode = args[0];
var signing = DateTimeOffset.FromUnixTimeSeconds(1_772_618_400);

if (mode == "gen")
{
    string baseDir = args[1], outDir = args[2];
    Directory.CreateDirectory(outDir);
    byte[] plain = File.ReadAllBytes(Path.Combine(baseDir, "base-plain.pdf.txt"));
    byte[] form = File.ReadAllBytes(Path.Combine(baseDir, "base-form.pdf.txt"));
    using var rsa = PdfDigitalId.ImportPfx(File.ReadAllBytes(args[3]), "pass word");
    using var ecKey = ECDsa.Create(ECCurve.NamedCurves.nistP256);
    var ecRequest = new CertificateRequest("CN=Grace Hopper", ecKey, HashAlgorithmName.SHA256);
    ecRequest.CertificateExtensions.Add(new X509KeyUsageExtension(X509KeyUsageFlags.DigitalSignature | X509KeyUsageFlags.NonRepudiation, true));
    using var ec = ecRequest.CreateSelfSigned(signing.AddDays(-30), signing.AddDays(3650));
    File.WriteAllBytes(Path.Combine(outDir, "ec-anchor.der"), ec.RawData);
    File.WriteAllBytes(Path.Combine(outDir, "rsa-anchor.der"), rsa.RawData);

    void Save(string name, byte[] bytes) => File.WriteAllBytes(Path.Combine(outDir, name), bytes);
    Save("cs-rsa-cades-sha256.pdf", PdfSigner.Sign(plain, new PdfSignRequest(rsa, signing)));
    Save("cs-rsa-pkcs7-sha384.pdf", PdfSigner.Sign(plain, new PdfSignRequest(rsa, signing) { Format = SignatureFormat.Pkcs7Detached, Digest = HashAlgorithmName.SHA384 }));
    Save("cs-rsa-cades-sha512.pdf", PdfSigner.Sign(plain, new PdfSignRequest(rsa, signing) { Digest = HashAlgorithmName.SHA512 }));
    Save("cs-ec-cades-sha256.pdf", PdfSigner.Sign(plain, new PdfSignRequest(ec, signing)));
    Save("cs-ec-pkcs7-sha512.pdf", PdfSigner.Sign(plain, new PdfSignRequest(ec, signing) { Format = SignatureFormat.Pkcs7Detached, Digest = HashAlgorithmName.SHA512 }));
    Save("cs-form-field.pdf", PdfSigner.Sign(form, new PdfSignRequest(rsa, signing) { FieldName = "Approval", Reason = "I approve" }));
    Save("cs-form-certified-formfill.pdf", PdfSigner.Sign(form, new PdfSignRequest(rsa, signing) { FieldName = "Approval", Reason = "I approve", Certify = CertificationLevel.FormFill }));
    Save("cs-form-certified-annotate.pdf", PdfSigner.Sign(form, new PdfSignRequest(rsa, signing) { FieldName = "Approval", Certify = CertificationLevel.Annotate }));
    Save("cs-form-certified-nochanges.pdf", PdfSigner.Sign(form, new PdfSignRequest(rsa, signing) { FieldName = "Approval", Certify = CertificationLevel.NoChanges }));
    Save("cs-form-lock-include-name.pdf", PdfSigner.Sign(form, new PdfSignRequest(rsa, signing) { FieldName = "Approval", Certify = CertificationLevel.FormFill, Lock = new FieldLock(FieldLockAction.Include, ["name"]) }));
    var first = PdfSigner.Sign(plain, new PdfSignRequest(rsa, signing));
    Save("cs-two-signatures.pdf", PdfSigner.Sign(first, new PdfSignRequest(ec, signing.AddMinutes(1))));
    Save("cs-visible.pdf", PdfSigner.Sign(plain, new PdfSignRequest(rsa, signing) { Rect = new PdfRect(100, 100, 300, 160), Reason = "Checked", Location = "Kingston" }));
    return 0;
}

if (mode == "verify")
{
    string dir = args[1];
    var anchors = new Dictionary<string, X509Certificate2>();
    foreach (var f in Directory.GetFiles(dir, "*-anchor.der")) anchors[Path.GetFileName(f)] = X509CertificateLoader.LoadCertificate(File.ReadAllBytes(f));
    var now = signing.AddDays(1);
    var sb = new StringBuilder();
    foreach (var file in Directory.GetFiles(dir, "*.pdf").OrderBy(f => Path.GetFileName(f), StringComparer.Ordinal))
    {
        byte[] bytes = File.ReadAllBytes(file);
        foreach (var (label, list) in new[] { ("untrusted", new List<X509Certificate2>()), ("trusted", anchors.Values.ToList()) })
        {
            IReadOnlyList<SignatureReport> reports;
            try { reports = PdfSignatureVerifier.Verify(bytes, new VerifyOptions { TrustAnchors = list, Now = now }); }
            catch (Exception e) { sb.AppendLine($"{Path.GetFileName(file)} {label} error {e.GetType().Name}"); continue; }
            sb.AppendLine($"{Path.GetFileName(file)} {label} count={reports.Count}");
            foreach (var r in reports)
            {
                string changes = string.Join(",", r.Changes.Changes.Select(c => $"{c.Kind}:{(c.Allowed ? "allowed" : "denied")}").Distinct().OrderBy(x => x, StringComparer.Ordinal));
                sb.AppendLine($"  #{r.Index} kind={r.Kind} sub={r.SubFilter} verdict={r.Verdict} problems=[{string.Join(",", r.Problems.Select(p => p.ToString()).OrderBy(x => x, StringComparer.Ordinal))}] level={r.Level} cert={(int)r.Certification} whole={r.CoversWholeFile} field={r.FieldName} name={r.SignerName} reason={r.Reason} changes=[{changes}]");
            }
        }
    }
    Console.Write(sb.ToString());
    return 0;
}
return 1;
