using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Reflection;
using System.Text;

// Dumps the Haltech Platinum tune map (parameter addresses, sizes, limits,
// units and enumerations) by instantiating the vendor settings tree inside
// ECUManager.exe through reflection.
//
// The settings classes are `internal`, so reflection is the only way in.
// Compiled with mcs (Mono), so this avoids modern C# syntax on purpose.
class DumpTuneMap
{
    static Assembly asm;
    static Type numberSettingType;
    static Type optionSettingType;
    static readonly StringBuilder scratch = new StringBuilder();

    static object Create(Type type, params object[] args)
    {
        // Activator's default binder refuses these internal constructors, so
        // resolve the ConstructorInfo ourselves and invoke it directly.
        foreach (ConstructorInfo c in type.GetConstructors(
                     BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Instance))
        {
            ParameterInfo[] ps = c.GetParameters();
            if (ps.Length != args.Length) continue;
            bool ok = true;
            for (int i = 0; i < ps.Length; i++)
            {
                if (args[i] == null) continue;
                if (!ps[i].ParameterType.IsInstanceOfType(args[i])) { ok = false; break; }
            }
            if (ok) return c.Invoke(args);
        }
        throw new MissingMethodException(
            "no constructor of " + type.FullName + " takes " + args.Length + " arguments");
    }

    static PropertyInfo FindProp(object o, string name)
    {
        // Walk from the most-derived type down, looking at declared members
        // only: subclasses hide base properties with `new` (OptionMapSetting.Size
        // hides Setting.Size), and a non-DeclaredOnly lookup throws
        // AmbiguousMatchException on those.
        Type type = o.GetType();
        while (type != null)
        {
            PropertyInfo p = type.GetProperty(name,
                BindingFlags.Public | BindingFlags.NonPublic
                | BindingFlags.Instance | BindingFlags.DeclaredOnly);
            if (p != null) return p;
            type = type.BaseType;
        }
        return null;
    }

    static object Prop(object o, string name)
    {
        PropertyInfo p = FindProp(o, name);
        if (p == null) return null;
        try { return p.GetValue(o, null); } catch { return null; }
    }

    static FieldInfo FindField(object o, string name)
    {
        Type type = o.GetType();
        while (type != null)
        {
            FieldInfo f = type.GetField(name,
                BindingFlags.Public | BindingFlags.NonPublic
                | BindingFlags.Instance | BindingFlags.DeclaredOnly);
            if (f != null) return f;
            type = type.BaseType;
        }
        return null;
    }

    /// Reads a public instance *field* (OptionMapSetting.Item exposes Text and
    /// Value as fields rather than properties).
    static object Field(object o, string name)
    {
        FieldInfo f = FindField(o, name);
        if (f == null) return null;
        try { return f.GetValue(o); } catch { return null; }
    }

    static string FieldStr(object o, string name) { return Field(o, name) as string; }

    static int FieldInt(object o, string name)
    {
        object v = Field(o, name);
        if (v == null) return -1;
        try { return Convert.ToInt32(v, CultureInfo.InvariantCulture); }
        catch { return -1; }
    }

    static string Str(object o, string name)
    {
        return Prop(o, name) as string;
    }

    static int Int(object o, string name)
    {
        object v = Prop(o, name);
        if (v == null) return -1;
        try { return Convert.ToInt32(v, CultureInfo.InvariantCulture); }
        catch { return -1; }
    }

    static List<object> Enumerate(object collection)
    {
        List<object> list = new List<object>();
        IEnumerable e = collection as IEnumerable;
        if (e == null) return list;
        foreach (object item in e)
            if (item != null) list.Add(item);
        return list;
    }

    static void Main(string[] args)
    {
        string exe = args[0];
        string outFile = args.Length > 1 ? args[1] : "tune_map.json";

        asm = Assembly.LoadFrom(exe);
        numberSettingType = asm.GetType("com.Haltech.ECUManager.Core.ECUMap.Settings.NumberMapSetting", true);
        optionSettingType = asm.GetType("com.Haltech.ECUManager.Core.ECUMap.Settings.OptionMapSetting", true);

        Type eepromType = asm.GetType("com.Haltech.ECUManager.Core.EepromHandling.Eeprom", true);
        Type mapResourcesType = asm.GetType("com.Haltech.ECUManager.Core.ECUMap.Settings.MapResources", true);
        Type writerType = asm.GetType("com.Haltech.GenericLibrary.Tools.SystemLog+Writer", true);

        // A blank 64 KiB calibration: constructing the tree only binds offsets,
        // it does not read values.
        object eeprom = Create(eepromType, new object[] { new byte[0x10000] });
        object mapResources = Create(mapResourcesType);
        object writer = Create(writerType, new object[] { null, "tunemap-dump", null, null, 0 });

        string[] labels = { "BKTheta_1_11", "BKTheta_1_12", "BKTheta_1_13" };
        string[] filters = {
            "com.Haltech.ECUManager.Core.ECUMap.Versioning.Filters.BKTheta.EType2_Filter_BKTheta_01_11",
            "com.Haltech.ECUManager.Core.ECUMap.Versioning.Filters.BKTheta.EType2_Filter_BKTheta_01_12",
            "com.Haltech.ECUManager.Core.ECUMap.Versioning.Filters.BKTheta.EType2_Filter_BKTheta_01_13"
        };
        string[] maps = {
            "com.Haltech.ECUManager.Core.ECUMap.Versioning.V_01_11.EType2_01_11.EType2_01_11_ECUMap",
            "com.Haltech.ECUManager.Core.ECUMap.Versioning.V_01_12.EType2_01_12.EType2_01_12_ECUMap",
            "com.Haltech.ECUManager.Core.ECUMap.Versioning.V_01_13.EType2_01_13.EType2_01_13_ECUMap"
        };

        StringBuilder sb = new StringBuilder();
        sb.Append("{\n  \"generated_from\": ").Append(Json(exe));
        sb.Append(",\n  \"variants\": {\n");

        for (int i = 0; i < labels.Length; i++)
        {
            Console.Error.WriteLine("== " + labels[i]);

            // The ECUMap is the top-level entry point: it wires MapResources
            // (conditions, IO options, trigger supplier) and builds the
            // settings tree through CreateSettings().
            object variantFilter = Create(asm.GetType(filters[i], true));
            object map = Create(asm.GetType(maps[i], true), eeprom, variantFilter, writer);
            object settings = Prop(map, "Settings");
            if (settings == null)
                throw new Exception("ECUMap.Settings returned null for " + labels[i]);
            Console.Error.WriteLine("   settings: " + settings.GetType().Name);

            List<string> entries = new List<string>();
            Walk(settings, entries);

            sb.Append("    ").Append(Json(labels[i])).Append(": {\n");
            sb.Append("      \"ecu_map_type\": ").Append(Json(maps[i])).Append(",\n");
            sb.Append("      \"count\": ").Append(entries.Count).Append(",\n");
            sb.Append("      \"entries\": [\n").Append(string.Join(",\n", entries.ToArray()));
            sb.Append("\n      ]\n    }");
            if (i < labels.Length - 1) sb.Append(',');
            sb.Append('\n');
            Console.Error.WriteLine("   " + entries.Count + " entries");
        }

        sb.Append("  }\n}\n");
        System.IO.File.WriteAllText(outFile, sb.ToString());
        Console.Error.WriteLine("wrote " + outFile);
    }

    static void Walk(object node, List<string> outEntries)
    {
        List<object> children = Enumerate(Prop(node, "SettingObjects"));
        foreach (object child in children)
            Walk(child, outEntries);

        foreach (object s in Enumerate(Prop(node, "Settings")))
            outEntries.Add(Describe(node, s));
    }

    static bool HasProp(object o, string name) { return FindProp(o, name) != null; }

    /// A Setting has no AbsAddress property (only SettingObject does), so walk
    /// the Parent chain summing offsets: own offset + every ancestor's offset.
    static int AbsoluteAddress(object node)
    {
        int addr = Int(node, "Offset");
        object parent = Prop(node, "Parent");
        int guard = 0;
        while (parent != null && guard++ < 16)
        {
            addr += Int(parent, "Offset");
            parent = Prop(parent, "Parent");
        }
        return addr;
    }

    static string Describe(object owner, object s)
    {
        StringBuilder sb = new StringBuilder();
        sb.Append("        {");
        sb.Append("\"path\": ").Append(Json(PathOf(owner, s)));
        sb.Append(", \"group\": ").Append(Json(Str(owner, "Name") ?? owner.GetType().Name));
        sb.Append(", \"name\": ").Append(Json(Str(s, "Name")));
        sb.Append(", \"type\": ").Append(Json(s.GetType().Name));
        sb.Append(", \"offset\": ").Append(Int(s, "Offset"));
        sb.Append(", \"abs_address\": ").Append(Int(s, "AbsAddress") >= 0 || !HasProp(s, "AbsAddress") ? AbsoluteAddress(s) : Int(s, "AbsAddress"));
        sb.Append(", \"size\": ").Append(Int(s, "Size"));

        if (numberSettingType.IsInstanceOfType(s))
        {
            sb.Append(", \"min\": ").Append(Int(s, "Min"));
            sb.Append(", \"max\": ").Append(Int(s, "Max"));
            object unit = Prop(s, "UnitType");
            sb.Append(", \"unit\": ").Append(Json(unit == null ? null : unit.ToString()));
        }

        if (optionSettingType.IsInstanceOfType(s))
        {
            sb.Append(", \"bit_start\": ").Append(Int(s, "BitStart"));
            sb.Append(", \"bit_end\": ").Append(Int(s, "BitEnd"));
            sb.Append(", \"out_of_range\": ").Append(Int(s, "OutOfRangeValue"));
            List<object> items = Enumerate(Prop(s, "ListItems"));
            if (items.Count > 0)
            {
                List<string> opts = new List<string>();
                foreach (object it in items)
                {
                    opts.Add("{\"value\": " + FieldInt(it, "Value") + ", \"label\": "
                             + Json(FieldStr(it, "Text")) + "}");
                }
                sb.Append(", \"options\": [").Append(string.Join(", ", opts.ToArray())).Append(']');
            }
        }

        object dv = Prop(s, "DefaultValue");
        if (dv != null)
            sb.Append(", \"default\": ").Append(Json(Convert.ToString(dv, CultureInfo.InvariantCulture)));

        sb.Append(", \"details\": ").Append(Details(s));
        sb.Append('}');
        return sb.ToString();
    }

    /// Generic safety net: emit every public instance member whose value is a
    /// primitive, string or enum. This picks up subtype-specific fields that we
    /// do not special-case (BitsSetting.BitStart/BitEnd,
    /// MapDataAdapter.ElementWidthInBytes, ...) without hand-coding each type.
    static string Details(object s)
    {
        List<string> parts = new List<string>();
        Type type = s.GetType();
        while (type != null && type.Name != "Setting" && type.Name != "MarshalByRefObject"
               && type != typeof(object))
        {
            foreach (PropertyInfo p in type.GetProperties(
                         BindingFlags.Public | BindingFlags.Instance | BindingFlags.DeclaredOnly))
            {
                if (p.GetIndexParameters().Length > 0 || !p.CanRead) continue;
                object pv = null;
                try { pv = p.GetValue(s, null); } catch { continue; }
                AddDetail(parts, p.Name, pv);
            }
            foreach (FieldInfo f in type.GetFields(
                         BindingFlags.Public | BindingFlags.Instance | BindingFlags.DeclaredOnly))
            {
                object fv = null;
                try { fv = f.GetValue(s); } catch { continue; }
                AddDetail(parts, f.Name, fv);
            }
            type = type.BaseType;
        }
        return "{" + string.Join(", ", parts.ToArray()) + "}";
    }

    static void AddDetail(List<string> parts, string name, object v)
    {
        if (v == null) return;
        Type t = v.GetType();
        if (t.IsEnum)
        {
            parts.Add(Json(name) + ": " + Json(v.ToString()));
        }
        else if (t == typeof(string) || t == typeof(int) || t == typeof(uint)
                 || t == typeof(short) || t == typeof(ushort) || t == typeof(byte)
                 || t == typeof(sbyte) || t == typeof(bool) || t == typeof(long)
                 || t == typeof(double) || t == typeof(float))
        {
            parts.Add(Json(name) + ": " + Json(Convert.ToString(v, CultureInfo.InvariantCulture)));
        }
    }

    static string PathOf(object owner, object s)
    {
        List<string> parts = new List<string>();
        string n = Str(s, "Name");
        if (!string.IsNullOrEmpty(n)) parts.Add(n);
        object cur = owner;
        int guard = 0;
        while (cur != null && guard++ < 16)
        {
            string nm = Str(cur, "Name");
            if (!string.IsNullOrEmpty(nm)) parts.Add(nm);
            cur = Prop(cur, "Parent");
        }
        parts.Reverse();
        return string.Join(".", parts.ToArray());
    }

    static string Json(string s)
    {
        if (s == null) return "null";
        scratch.Length = 0;
        scratch.Append('"');
        foreach (char c in s)
        {
            switch (c)
            {
                case '"': scratch.Append("\\\""); break;
                case '\\': scratch.Append("\\\\"); break;
                case '\n': scratch.Append("\\n"); break;
                case '\r': scratch.Append("\\r"); break;
                case '\t': scratch.Append("\\t"); break;
                default:
                    if (c < 0x20) scratch.Append("\\u").Append(((int)c).ToString("x4"));
                    else scratch.Append(c);
                    break;
            }
        }
        scratch.Append('"');
        return scratch.ToString();
    }
}
