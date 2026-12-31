module app;
import config, collector, server, db, tbw_prompt, std.stdio, std.exception;

// ===== CLI dispatch
void run(string[] args) {
    enum usage = "usage: perennis collectord|serve|status|drives|estimate|tbw-prompt <drive>|--version [--config FILE]";
    string path = "/etc/perennis/config.toml";
    if (args.length >= 3 && args[$-2] == "--config") {
        path = args[$-1];
        args = args[0..$-2];
    }
    enforce(args.length == 1 || (args.length == 2 && args[0] == "tbw-prompt"), usage);
    switch (args[0]) {
    case "--version":
        writeln("perennis 0.3.1");
        break;
    case "collectord":
        runCollector(path);
        break;
    case "serve":
        serve(path);
        break;
    case "status":
    case "drives":
    case "estimate":
        cli(args[0], Config.load(path, true));
        break;
    case "tbw-prompt":
        enforce(args.length == 2, "tbw-prompt needs a device name or serial");
        auto c = Config.load(path, true);
        auto conn = reader(c);
        scope (exit) conn.close();
        auto d = findDrive(conn, args[1]);
        writeln(render(c.settings["language"].str, d["model"].str, d["capacity_bytes"]));
        break;
    default:
        throw new Exception("unknown command");
    }
}

version (unittest) {
    unittest {
        run(["--version"]);
        assertThrown(run(["bogus"]));
    }
} else {
    int main(string[] args) {
        try {
            run(args[1..$]);
            return 0;
        }
        catch (Exception e) {
            stderr.writeln("perennis: ", e.msg);
            return 1;
        }
    }
}
