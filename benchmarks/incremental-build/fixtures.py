"""Deterministic inputs for BUILD. Each revision replaces at most one file."""

RULES = """public static class Rules
{
    private static int Rate() => 2;
    private static int Scale(int value) => value;
    private static int Scale(long value) => (int)value + 5;
    public static int Score(int value) => Rate() + Scale(value);
}
"""

CHOICE = """public static class Choice
{
    public static T Pick<T>(T left, T right) => left;
}
"""

DISCOUNT = "public enum Discount { Amount = 3 }\n"


def edits(sources, changes):
    """Yield immutable snapshots with an expected numeric result or diagnostic code."""
    for label, before, after, expected in changes:
        if before:
            path, = (name for name, text in sources.items() if before in text)
            sources = {**sources, path: sources[path].replace(before, after, 1)}
        yield label, sources, expected


def project(count):
    """Keep the edited declaration separate from its caller except in the one-file case."""
    files = {"App/Build.csxxproj": '<Project Sdk="CSharpX.Sdk" />\n'}
    main = """using System;
int total = Rules.Score(1);
total += Choice.Pick(10, 20);
total += (int)Discount.Amount;
"""
    # All filler methods contribute to the checked output, even after optimization.
    extra = max(0, count - 4)
    for i in range(1, extra + 1):
        name = f"Part{i:03}"
        files[f"App/{name}.csxx"] = (
            f"public static class {name} {{ public static int Read() => {i}; }}\n"
        )
        main += f"total += {name}.Read();\n"
    main += "Console.WriteLine(total);\nreturn total % 97;\n"
    if count == 1:
        main += RULES + CHOICE + DISCOUNT
    elif count >= 4:
        files.update({"App/Rules.csxx": RULES, "App/Choice.csxx": CHOICE, "App/Discount.csxx": DISCOUNT})
    else:
        raise ValueError("BUILD requires one or at least four CSharpX files")
    files["App/Program.csxx"] = main
    subtotal = extra * (extra + 1) // 2
    return edits(files, [
        ("cold", None, None, subtotal + 16),
        ("unchanged", None, None, subtotal + 16),
        ("private", "Rate() => 2", "Rate() => 7", subtotal + 21),
        # Changing the public parameter also switches which private overload handles the call.
        ("signature", "Score(int value)", "Score(long value)", subtotal + 26),
        ("generic", "=> left;", "=> right;", subtotal + 36),
        ("constant", "Amount = 3", "Amount = 8", subtotal + 41),
        ("incompatible", "Score(long value)", "Score(long value, int extra)", "CSXX2008"),
        ("restored", "Score(long value, int extra)", "Score(long value)", subtotal + 41),
    ])


def dependencies():
    library = """<Project Sdk="CSharpX.Sdk">
  <PropertyGroup><OutputType>Library</OutputType></PropertyGroup>
</Project>
"""
    return edits({
        "A/A.csxxproj": library,
        "B/B.csxxproj": library,
        "A/Bonus.csxx": "public static class Bonus { public static int Get() => 10; }\n",
        "B/Bonus.csxx": "public static class Bonus { public static int Get() => 20; }\n",
        "App/Build.csxxproj": """<Project Sdk="CSharpX.Sdk">
  <ItemGroup>
    <ProjectReference Include="../A/A.csxxproj" />
    <NativeCompile Include="value.c" />
  </ItemGroup>
</Project>
""",
        "App/Program.csxx": """using System;
using System.Runtime.InteropServices;
int total = Bonus.Get() + Native.Offset();
Console.WriteLine(total);
return total % 97;
static class Native
{
    [DllImport("__Internal")]
    public static extern int Offset();
}
""",
        "App/value.c": """#include "csxx.h"
#include "value.h"
int32_t Offset(void) { return 2 + OFFSET; }
""",
        "App/value.h": "#define OFFSET 3\n",
    }, [
        ("cold", None, None, 15),
        ("unchanged", None, None, 15),
        ("reference", "../A/A.csxxproj", "../B/B.csxxproj", 25),
        ("library", "=> 20;", "=> 30;", 35),
        ("native", "2 + OFFSET", "8 + OFFSET", 41),
        ("header", "#define OFFSET 3", "#define OFFSET 9", 47),
    ])
