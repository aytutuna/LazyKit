namespace LazyScan.Core;

public enum ColorMode
{
    Color,
    Grayscale,
    BlackWhite,
}

public sealed class AdjustmentSettings
{
    public bool AutoEnhance { get; set; } = false;
    public double Brightness { get; set; } = 0.0;
    public double Contrast { get; set; } = 1.0;
    public double Saturation { get; set; } = 1.0;
    public double Sharpness { get; set; } = 0.0;
    public bool Descreen { get; set; } = false;
    public bool RestoreFadedColors { get; set; } = false;
    public double BlackWhiteThreshold { get; set; } = 0.5;
    public bool RemoveSpecks { get; set; } = false;

    public bool IsIdentity =>
        !AutoEnhance && Brightness == 0 && Contrast == 1 && Saturation == 1
            && Sharpness == 0 && !Descreen && !RestoreFadedColors;
}

public sealed class RgbaImage(int width, int height, byte[] pixels)
{
    public int Width { get; } = width;
    public int Height { get; } = height;
    public byte[] Pixels { get; } = pixels;

    public RgbaImage RotatedQuarterTurns(int quarterTurns) => throw new NotSupportedException();
}
