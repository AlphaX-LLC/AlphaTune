using System;
using System.IO;
using System.Linq;
using System.Reflection.Metadata;
using System.Reflection.PortableExecutable;

class DumpResources
{
    static int Main(string[] args)
    {
        string asm = args[0];
        string outDir = args.Length > 1 ? args[1] : "resources";
        Directory.CreateDirectory(outDir);

        using var fs = File.OpenRead(asm);
        using var pe = new PEReader(fs);
        var md = pe.GetMetadataReader();

        var cor = pe.PEHeaders.CorHeader!;
        var resDir = cor.ResourcesDirectory;
        int resRva = resDir.RelativeVirtualAddress;
        int resSize = resDir.Size;
        var resBlob = pe.GetSectionData(resRva).GetContent(0, resSize);

        int count = 0;
        long total = 0;
        foreach (var handle in md.ManifestResources)
        {
            var r = md.GetManifestResource(handle);
            string name = md.GetString(r.Name);
            if (r.Implementation.Kind != HandleKind.AssemblyReference)
            {
                int off = (int)r.Offset;
                int len = BitConverter.ToInt32(resBlob.AsSpan(off, 4));
                var data = resBlob.Slice(off + 4, len).ToArray();
                string safe = name.Replace('/', '_').Replace('\\', '_');
                File.WriteAllBytes(Path.Combine(outDir, safe), data);
                count++;
                total += len;
                if (data.Length > 1000)
                    Console.WriteLine($"{len,10}  {name}");
            }
        }
        Console.WriteLine($"--- {count} embedded resources, {total} bytes total");
        return 0;
    }
}
