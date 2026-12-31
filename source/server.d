module server;
import jsonwriter, config, control, db, smart, fio, pages, tbw_prompt, timeutil;
import std.socket, std.ascii, std.utf, core.time, core.thread;

// ===== Query decoding
string decodeQuery(string s) {
    char[] result;
    while (s.length) {
        char c = s[0];
        s = s[1..$];
        if (c == '%') {
            if (s.length < 2 || !isHexDigit(s[0]) || !isHexDigit(s[1])) return null;
            c = cast(char) to!ubyte(s[0..2], 16);
            s = s[2..$];
        } else if (c == '+') c = ' ';
        result ~= c;
    }
    try {
        validate(result);
    } catch (Exception) {
        return null;
    }
    return result.length ? result.idup : "";
}

string param(string q, string k) {
    foreach (part; q.split("&")) if (part.startsWith(k ~ "=")) return decodeQuery(part[k.length+1..$]);
    return null;
}

bool validToken(string s) {
    return s.length && s.all!(c => c >= 33 && c <= 126 && !";,\"\\".canFind(c));
}

bool page(string p) {
    return ["/", "/drive", "/settings", "/processes", "/speedtest"].canFind(p);
}

void respond(Socket s, string status, string kind, string body, string extra = "") {
    writeAll(s, format("HTTP/1.1 %s\r\nContent-Type: %s; charset=utf-8\r\nContent-Length: %d\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; frame-ancestors 'none'; base-uri 'none'\r\nX-Content-Type-Options: nosniff\r\n%s\r\n%s", status, kind, body.length, extra, body));
}

// ===== API
J api(Config c, string file, string method, string path, string q, string body) {
    if (method == "POST") {
        switch (path) {
        case "/api/settings":
            synchronized {
                auto settings = settingsFrom(parseJSON(body, JSONOptions.strictParsing), false);
                auto cfg = Config.load(file);
                cfg.settings = settings;
                cfg.save(file);
                return call(c.socket_path, "config_reload");
            }
        case "/api/smart/refresh":
            return call(c.socket_path, "smart_refresh");
        case "/api/speedtest":
            auto j = job(parseJSON(body, JSONOptions.strictParsing));
            validateJob(j);
            return call(c.socket_path, "speedtest", j);
        default:
            throw new Exception("unknown endpoint");
        }
    }
    if (path == "/api/settings") return c.settings;
    auto conn = reader(c);
    scope (exit) conn.close();
    string serial() {
        auto id = param(q, "serial");
        enforce(id !is null, "missing serial");
        return id;
    }
    switch (path) {
    case "/api/drives":
        return drives(conn, c.settings, J.init, now());
    case "/api/drive":
        return drives(conn, c.settings, J(serial()), now());
    case "/api/processes":
        auto range = param(q, "range");
        return processes(conn, now(), range is null ? "24h" : range);
    case "/api/tbw-prompt":
        auto d = findDrive(conn, serial());
        auto lang = param(q, "lang");
        if (lang != "ja" && lang != "en") lang = c.settings["language"].str;
        auto v = obj();
        v["prompt"] = render(lang, d["model"].str, d["capacity_bytes"]);
        return v;
    case "/api/speedtests":
        return history(conn);
    case "/api/dbinfo":
        auto i = info(conn, c);
        string[] missing;
        foreach (name; ["smartctl", "fio"]) if (!tool(name)) missing ~= name;
        i["missing"] = missing;
        i["smart_sec"] = c.settings["smart_sec"];
        return i;
    default:
        throw new Exception("unknown endpoint");
    }
}

// ===== Framing, authentication, and assets
void handle(Socket s, string file) {
    s.setOption(SocketOptionLevel.SOCKET, SocketOption.RCVTIMEO, 10.seconds);
    s.setOption(SocketOptionLevel.SOCKET, SocketOption.SNDTIMEO, 15.seconds);
    char[16384] buf;
    size_t used;
    ptrdiff_t end = -1;
    while (end < 0) {
        enforce(used < buf.length, "invalid headers");
        auto n = s.receive(buf[used..$]);
        enforce(n > 0, "invalid headers");
        used += n;
        end = buf[0..used].indexOf("\r\n\r\n");
    }
    auto lines = buf[0..end].idup.split("\r\n");
    auto req = lines[0].split;
    enforce(req.length >= 2, "invalid request");
    auto method = req[0];
    auto target = req[1].findSplit("?");
    auto path = target[0], q = target[2];
    auto c = Config.load(file);
    auto token = c.token;
    enforce(validToken(token), "authentication disabled");
    bool auth, json;
    size_t len;
    foreach (line; lines[1..$]) {
        auto f = line.findSplit(":");
        enforce(f[1].length, "header");
        auto v = f[2].strip;
        switch (std.string.toLower(f[0])) {
        case "cookie":
            auth = v.split(";").any!(p => p.strip == "perennis_token=" ~ token);
            break;
        case "content-length":
            len = to!size_t(v);
            break;
        case "content-type":
            json = v.findSplit(";")[0] == "application/json";
            break;
        case "transfer-encoding":
            throw new Exception("unsupported encoding");
        default:
            break;
        }
    }
    if (method == "GET" && param(q, "t") == token) {
        auto rest = q.split("&").filter!(p => p.length && !p.startsWith("t=")).join("&");
        auto location = (page(path) ? path : "/") ~ (rest.length ? "?" ~ rest : "");
        respond(s, "303 See Other", "text/plain", "", "Location: " ~ location ~ "\r\nSet-Cookie: perennis_token=" ~ token ~ "; HttpOnly; Path=/; SameSite=Strict\r\n");
        return;
    }
    if (!auth) {
        respond(s, "401 Unauthorized", "text/plain", "Unauthorized");
        return;
    }
    enforce((method == "GET" || method == "POST" && json) && len <= 1048576, "invalid request");
    if (path.startsWith("/api/")) {
        auto body = new char[len];
        auto count = min(len, used-end-4);
        body[0..count] = buf[end+4..end+4+count];
        while (count < len) {
            auto n = s.receive(body[count..$]);
            enforce(n > 0, "invalid body");
            count += n;
        }
        respond(s, "200 OK", "application/json", encode(api(c, file, method, path, q, body.idup)));
        return;
    }
    enforce(method == "GET", "invalid method");
    if (page(path)) {
        respond(s, "200 OK", "text/html", shell(c.settings["language"].str));
        return;
    }
    switch (path) {
    case "/assets/app.js":
        respond(s, "200 OK", "text/javascript", import("app.js"));
        break;
    case "/assets/style.css":
        respond(s, "200 OK", "text/css", import("style.css"));
        break;
    case "/assets/i18n.json":
        respond(s, "200 OK", "application/json", import("i18n.json"));
        break;
    default:
        respond(s, "404 Not Found", "text/plain", "404");
    }
}

// ===== Service startup
void serve(string file) {
    auto c = Config.load(file);
    enforce(validToken(c.token), "set a nonempty cookie-safe webui.token");
    auto addr = getAddress(c.bind, c.port)[0];
    auto listener = new Socket(addr.addressFamily, SocketType.STREAM);
    listener.setOption(SocketOptionLevel.SOCKET, SocketOption.REUSEADDR, 1);
    listener.bind(addr);
    listener.listen(128);
    void worker() {
        while (true) {
            Socket s;
            try {
                s = listener.accept();
            } catch (SocketAcceptException) {
                continue;
            }
            scope (exit) s.close();
            try {
                handle(s, file);
            }
            catch (Exception e) {
                auto v = obj();
                v["error"] = e.msg;
                try {
                    respond(s, "400 Bad Request", "application/json", encode(v));
                } catch (Exception) {
                }
            }
        }
    }
    foreach (i; 0..11) new Thread(&worker).start();
    worker();
}

unittest {
    assert(param("t=x&serial=A%2BB+1", "serial") == "A+B 1" && decodeQuery("%g0") is null);
}

unittest {
    assert(!validToken("") && !validToken("bad\r\nheader") && validToken("safe_123-xyz"));
}
