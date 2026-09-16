using System;
using System.Linq;
using Mono.Cecil;
using Mono.Cecil.Cil;

// Makes ECUManager.exe's settings tree constructible outside .NET Framework.
//
// `Filter.CreateGetMethodHandle()` reads the private CLR field `_methodDesc`
// off System.Runtime.Remoting.Messaging.Message via a DynamicMethod - internals
// that Mono does not expose, so the type initialiser throws. `Filter.GetFilter`
// is the only consumer, and it wraps the settings object in a RealProxy purely
// to apply variant-specific setting filters.
//
// Both are rewritten to a null handle / identity pass-through, so the settings
// tree builds *unfiltered* - which is what we want for documenting the tune map.
// The patched assembly is for local analysis only and is never redistributed.
class PatchAssembly
{
    static void Main(string[] args)
    {
        string input = args[0];
        string output = args[1];

        var resolver = new DefaultAssemblyResolver();
        resolver.AddSearchDirectory(System.IO.Path.GetDirectoryName(input));
        AssemblyDefinition asm = AssemblyDefinition.ReadAssembly(
            input, new ReaderParameters { AssemblyResolver = resolver });

        TypeDefinition filter = asm.MainModule.Types.First(
            t => t.FullName == "com.Haltech.ECUManager.Core.ECUMap.Filtering.Filter");

        MethodDefinition getHandle = filter.Methods.First(m => m.Name == "CreateGetMethodHandle");
        ReplaceBody(getHandle, false);

        MethodDefinition getFilter = filter.Methods.First(
            m => m.Name == "GetFilter" && m.HasGenericParameters);
        ReplaceBody(getFilter, true);

        asm.Write(output);
        Console.WriteLine("wrote " + output);
    }

    /// Rewrites the body to `return <firstArg>;` (or `return null;`).
    static void ReplaceBody(MethodDefinition method, bool returnFirstArg)
    {
        MethodBody body = method.Body;
        body.Instructions.Clear();
        body.ExceptionHandlers.Clear();
        body.Variables.Clear();

        ILProcessor il = body.GetILProcessor();
        il.Append(il.Create(returnFirstArg ? OpCodes.Ldarg_0 : OpCodes.Ldnull));
        il.Append(il.Create(OpCodes.Ret));

        body.MaxStackSize = 1;
        body.InitLocals = false;
        Console.WriteLine("   patched " + method.Name + " -> "
                          + (returnFirstArg ? "return target" : "return null"));
    }
}
