using System;
using System.Collections;
using System.IO;
using System.Resources;

class UnpackResources
{
    static int Main(string[] args)
    {
        string inDir = args[0];
        string outDir = args[1];
        Directory.CreateDirectory(outDir);
        int files = 0, entries = 0;
        foreach (var f in Directory.GetFiles(inDir, "*.resources"))
        {
            string stem = Path.GetFileName(f);
            string sub = Path.Combine(outDir, stem);
            try
            {
                using var fs = File.OpenRead(f);
                using var rr = new ResourceReader(fs);
                foreach (DictionaryEntry e in rr)
                {
                    string name = (string)e.Key;
                    string target;
                    if (e.Value is byte[] b)
                    {
                        target = Path.Combine(sub, name);
                        Directory.CreateDirectory(Path.GetDirectoryName(target)!);
                        File.WriteAllBytes(target, b);
                        entries++;
                        if (b.Length > 20000)
                            Console.WriteLine($"{b.Length,10}  {stem} :: {name}");
                    }
                    else if (e.Value is string s)
                    {
                        target = Path.Combine(sub, "__strings__", name + ".txt");
                        Directory.CreateDirectory(Path.GetDirectoryName(target)!);
                        File.WriteAllText(target, s);
                        entries++;
                    }
                    else
                    {
                        target = Path.Combine(sub, "__other__", name + ".bin");
                        Directory.CreateDirectory(Path.GetDirectoryName(target)!);
                        File.WriteAllText(target, e.Value?.ToString() ?? "");
                        entries++;
                    }
                }
                files++;
            }
            catch (Exception ex)
            {
                Console.Error.WriteLine($"FAIL {stem}: {ex.Message}");
            }
        }
        Console.WriteLine($"--- unpacked {entries} entries from {files} resource files");
        return 0;
    }
}
