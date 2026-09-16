// Ghidra headless post-analysis script for the Haltech BKTheta firmware blob.
//
// Usage: -postScript DumpFirmware.java <output_file> [extra_addr ...]
//
// Emits a structural report: memory map, PowerPC exception vector table,
// function inventory, defined strings, and cross-references to any addresses
// supplied on the command line (used to locate calibration/RAM access sites).
//
// Written in Java rather than Python: Ghidra 12 routes `.py` to PyGhidra, which
// is not available in this headless setup, whereas Java scripts always compile
// and run.

import java.io.PrintWriter;
import java.util.ArrayList;
import java.util.List;

import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Data;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.FunctionIterator;
import ghidra.program.model.listing.Listing;
import ghidra.program.model.mem.Memory;
import ghidra.program.model.mem.MemoryBlock;
import ghidra.program.model.symbol.Reference;
import ghidra.program.model.symbol.SymbolIterator;

public class DumpFirmware extends GhidraScript {

    @Override
    public void run() throws Exception {
        String[] args = getScriptArgs();
        if (args.length < 1) {
            printerr("usage: DumpFirmware.java <output_file> [addr ...]");
            return;
        }

        List<Long> extras = new ArrayList<Long>();
        for (int i = 1; i < args.length; i++) {
            try {
                extras.add(Long.decode(args[i]));
            }
            catch (NumberFormatException e) {
                printerr("ignoring bad address: " + args[i]);
            }
        }

        Memory mem = currentProgram.getMemory();
        Listing listing = currentProgram.getListing();

        PrintWriter w = new PrintWriter(args[0], "UTF-8");

        w.println("program      : " + currentProgram.getName());
        w.println("executable   : " + currentProgram.getExecutablePath());
        w.println("language     : " + currentProgram.getLanguageID());
        w.println("image base   : " + currentProgram.getImageBase());
        w.println("pointer size : " + currentProgram.getDefaultPointerSize());

        // ---- memory map -------------------------------------------------
        w.println();
        w.println("=== memory blocks ===");
        long total = 0;
        for (MemoryBlock b : mem.getBlocks()) {
            total += b.getSize();
            w.printf("  %-16s %s - %s  size=%d  r=%s w=%s x=%s%n",
                b.getName(), b.getStart(), b.getEnd(), b.getSize(),
                b.isRead(), b.isWrite(), b.isExecute());
        }
        w.println("  total mapped: " + total + " bytes");

        // ---- PowerPC exception vector table ------------------------------
        // MPC5xx places 32 exception vectors at 8-byte intervals (0x00..0xFF).
        w.println();
        w.println("=== exception vector table (0x00..0xFF) ===");
        for (int off = 0; off < 0x100; off += 8) {
            Address a = toAddr(off);
            long hi = mem.getInt(a) & 0xFFFFFFFFL;
            long lo = mem.getInt(a.add(4)) & 0xFFFFFFFFL;
            int opcode = (int) (hi >>> 26);
            String note = "";
            if (opcode == 18) { // b / ba
                long li = hi & 0x03FFFFFCL;
                if (li >= 0x02000000L) {
                    li -= 0x04000000L; // sign extend 26-bit displacement
                }
                boolean absolute = (hi & 0x2) != 0;
                long target = absolute ? li : (off + li);
                note = String.format("  b%s -> 0x%X", absolute ? "a" : "", target);
            }
            else if (hi == 0x4C000064L) {
                note = "  (unused / default handler)";
            }
            w.printf("  %04X: %08X %08X%s%n", off, hi, lo, note);
        }

        // ---- functions ---------------------------------------------------
        w.println();
        int nfunc = 0;
        StringBuilder funcs = new StringBuilder();
        FunctionIterator fit = currentProgram.getFunctionManager().getFunctions(true);
        while (fit.hasNext()) {
            Function f = fit.next();
            nfunc++;
            funcs.append(String.format("  %s  %-34s size=%d%n",
                f.getEntryPoint(), f.getName(),
                f.getBody() == null ? 0 : f.getBody().getNumAddresses()));
        }
        w.println("=== functions: " + nfunc + " ===");
        w.print(funcs.toString());

        // ---- symbols -----------------------------------------------------
        w.println();
        w.println("=== defined symbols ===");
        SymbolIterator sit = currentProgram.getSymbolTable().getAllSymbols(true);
        int nsym = 0;
        while (sit.hasNext()) {
            ghidra.program.model.symbol.Symbol s = sit.next();
            w.printf("  %s  %s%n", s.getAddress(), s.getName());
            nsym++;
            if (nsym > 4000) {
                w.println("  ... truncated");
                break;
            }
        }
        w.println("  (total " + nsym + ")");

        // ---- strings -----------------------------------------------------
        w.println();
        w.println("=== defined strings ===");
        int nstr = 0;
        for (Data d : listing.getDefinedData(true)) {
            Object v = d.getValue();
            if (v instanceof String && ((String) v).length() >= 3) {
                w.printf("  %s  %s%n", d.getAddress(), v);
                nstr++;
            }
        }
        w.println("  (total " + nstr + ")");

        // ---- cross-references to requested addresses ---------------------
        for (Long addrVal : extras) {
            Address a = toAddr(addrVal.longValue());
            w.println();
            w.printf("=== references to 0x%X ===%n", addrVal.longValue());
            int n = 0;
            for (Reference r : currentProgram.getReferenceManager().getReferencesTo(a)) {
                Function from = currentProgram.getFunctionManager()
                    .getFunctionContaining(r.getFromAddress());
                w.printf("  from %s  type=%s  fn=%s%n", r.getFromAddress(),
                    r.getReferenceType(), from == null ? "-" : from.getName());
                n++;
            }
            w.println("  (" + n + " refs)");
        }

        w.close();
        println("wrote " + args[0]);
    }
}
