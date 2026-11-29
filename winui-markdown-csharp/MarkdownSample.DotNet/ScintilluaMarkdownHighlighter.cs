using Microsoft.UI.Xaml;
using System;
using System.IO;
using System.Runtime.InteropServices;
using WinUIEditor;

namespace MarkdownSample.DotNet;

internal static partial class ScintilluaMarkdownHighlighter
{
    private const int FirstPredefinedStyle = 32;
    private const int LastPredefinedStyle = 39;

    public static bool Attach(Editor editor, string baseDirectory, out string? error)
    {
        try
        {
            var lexers = Path.Combine(baseDirectory, "Scintillua");
            ScintilluaSetLibraryProperty("scintillua.lexers", lexers);
            var lexer = ScintilluaCreateLexer("markdown");
            if (lexer == nint.Zero)
            {
                error = Marshal.PtrToStringUTF8(ScintilluaGetCreateLexerError());
                return false;
            }

            editor.SetILexer((ulong)lexer.ToInt64());
            error = null;
            return true;
        }
        catch (Exception ex)
        {
            error = ex.Message;
            return false;
        }
    }

    public static void ApplyTheme(Editor editor, ElementTheme theme, ElementTheme actualTheme)
    {
        var dark = theme == ElementTheme.Dark
            || (theme == ElementTheme.Default && actualTheme == ElementTheme.Dark);

        var defaultFore = dark ? Rgb(0xD4, 0xD4, 0xD4) : Rgb(0x1F, 0x1F, 0x1F);
        var heading = dark ? Rgb(0x56, 0x9C, 0xD6) : Rgb(0x00, 0x5F, 0xB8);
        var list = dark ? Rgb(0xC5, 0x86, 0xC0) : Rgb(0xAF, 0x00, 0xDB);
        var stringColor = dark ? Rgb(0xCE, 0x91, 0x78) : Rgb(0xA3, 0x15, 0x15);
        var comment = dark ? Rgb(0x6A, 0x99, 0x55) : Rgb(0x00, 0x80, 0x00);
        var number = dark ? Rgb(0xB5, 0xCE, 0xA8) : Rgb(0x09, 0x86, 0x58);
        var keyword = dark ? Rgb(0xC5, 0x86, 0xC0) : Rgb(0x00, 0x00, 0xFF);
        var constant = dark ? Rgb(0x4F, 0xC1, 0xFF) : Rgb(0x00, 0x70, 0xC1);
        var function = dark ? Rgb(0xDC, 0xDC, 0xAA) : Rgb(0x79, 0x5E, 0x26);
        var type = dark ? Rgb(0x4E, 0xC9, 0xB0) : Rgb(0x26, 0x7F, 0x99);
        var variable = dark ? Rgb(0x9C, 0xDC, 0xFE) : Rgb(0x00, 0x10, 0x80);
        var tag = dark ? Rgb(0x56, 0x9C, 0xD6) : Rgb(0x80, 0x00, 0x00);
        var attribute = dark ? Rgb(0x9C, 0xDC, 0xFE) : Rgb(0x04, 0x51, 0xA5);
        var link = dark ? Rgb(0x4F, 0xC1, 0xFF) : Rgb(0x00, 0x66, 0xCC);
        var codeBackground = dark ? Rgb(0x2D, 0x2D, 0x30) : Rgb(0xF3, 0xF3, 0xF3);
        var error = dark ? Rgb(0xF4, 0x47, 0x47) : Rgb(0xE5, 0x14, 0x00);

        var baseSize = editor.StyleGetSize(FirstPredefinedStyle);
        if (baseSize <= 0)
        {
            baseSize = 12;
        }

        // Scintilla's default style is 32, not one of the named lexer styles. WinUIEdit
        // updates it for the visible editor, but a tab that was detached during the theme
        // change can keep the old foreground. Set it explicitly as well.
        editor.StyleSetFore(FirstPredefinedStyle, defaultFore);

        var namedStyles = editor.NamedStyles;
        for (var style = 0; style < namedStyles; style++)
        {
            if (style is >= FirstPredefinedStyle and <= LastPredefinedStyle)
            {
                continue;
            }

            editor.StyleSetFore(style, defaultFore);
            editor.StyleSetBold(style, false);
            editor.StyleSetItalic(style, false);
            editor.StyleSetUnderline(style, false);
            editor.StyleSetSize(style, baseSize);
        }

        for (var style = 0; style < namedStyles; style++)
        {
            if (style is >= FirstPredefinedStyle and <= LastPredefinedStyle)
            {
                continue;
            }

            var name = editor.NameOfStyle(style);
            if (string.IsNullOrEmpty(name) || name == "Unknown")
            {
                continue;
            }

            var span = name.AsSpan();
            var index = span.IndexOf('.');
            var root = index >= 0 ? span[..index] : span;
            var fore = defaultFore;
            var bold = false;
            var italic = false;
            var underline = false;
            int? size = null;
            int? background = null;

            switch (root)
            {
                case "heading":
                    fore = heading;
                    bold = true;
                    size = baseSize + name switch
                    {
                        "heading.h1" => 4,
                        "heading.h2" => 3,
                        "heading.h3" => 2,
                        "heading.h4" => 1,
                        _ => 0,
                    };
                    break;
                case "bold":
                    bold = true;
                    break;
                case "italic":
                    italic = true;
                    break;
                case "underline":
                    underline = true;
                    break;
                case "code":
                    fore = stringColor;
                    background = codeBackground;
                    break;
                case "link":
                case "reference":
                    fore = link;
                    underline = true;
                    break;
                case "list":
                    fore = list;
                    bold = true;
                    break;
                case "hr":
                    fore = heading;
                    bold = true;
                    break;
                case "tag":
                    fore = tag;
                    break;
                case "attribute":
                case "annotation":
                case "label":
                case "property":
                    fore = attribute;
                    break;
                case "string":
                case "regex":
                    fore = stringColor;
                    break;
                case "comment":
                    fore = comment;
                    italic = true;
                    break;
                case "number":
                    fore = number;
                    break;
                case "keyword":
                case "preprocessor":
                    fore = keyword;
                    break;
                case "constant":
                    fore = constant;
                    break;
                case "function":
                    fore = function;
                    break;
                case "class":
                case "type":
                    fore = type;
                    break;
                case "variable":
                    fore = variable;
                    break;
                case "pseudoclass":
                case "pseudoelement":
                    fore = type;
                    break;
                case "error":
                    fore = error;
                    break;
            }

            editor.StyleSetFore(style, fore);
            if (bold)
            {
                editor.StyleSetBold(style, true);
            }
            if (italic)
            {
                editor.StyleSetItalic(style, true);
            }
            if (underline)
            {
                editor.StyleSetUnderline(style, true);
            }
            if (size is { } headingSize)
            {
                editor.StyleSetSize(style, headingSize);
            }
            if (background is { } codeBackgroundColor)
            {
                editor.StyleSetBack(style, codeBackgroundColor);
            }
        }

        editor.Colourise(0, -1);
    }

    private static int Rgb(int red, int green, int blue)
    {
        return red | (green << 8) | (blue << 16);
    }

    [LibraryImport("scintillua.dll", EntryPoint = "SetLibraryProperty")]
    [UnmanagedCallConv(CallConvs = [typeof(System.Runtime.CompilerServices.CallConvStdcall)])]
    private static partial void ScintilluaSetLibraryProperty(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string key,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string value);

    [LibraryImport("scintillua.dll", EntryPoint = "CreateLexer")]
    [UnmanagedCallConv(CallConvs = [typeof(System.Runtime.CompilerServices.CallConvStdcall)])]
    private static partial nint ScintilluaCreateLexer([MarshalAs(UnmanagedType.LPUTF8Str)] string name);

    [LibraryImport("scintillua.dll", EntryPoint = "GetCreateLexerError")]
    [UnmanagedCallConv(CallConvs = [typeof(System.Runtime.CompilerServices.CallConvStdcall)])]
    private static partial nint ScintilluaGetCreateLexerError();
}