using Microsoft.UI.Xaml.Settings;
using System;

#if DISABLE_XAML_GENERATED_MAIN

namespace MarkdownSample.DotNet;

public static partial class Program
{
    [STAThread]
    public static void Main()
    {
        XamlOptionalChanges.EnableChange(XamlChangeId.DefaultStyleOptimizations);
        XamlOptionalChanges.EnableChange(XamlChangeId.DeferContextFlyoutInit);
        XamlOptionalChanges.EnableChange(XamlChangeId.IconNoGridOptimization);
        XamlOptionalChanges.EnableChange(XamlChangeId.OptimizeApplyStyles);
        XamlGeneratedProgram.XamlGeneratedMain();
    }
}
#endif