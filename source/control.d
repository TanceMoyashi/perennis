module control;
import jsonwriter, fio, std.socket, core.time;

// ===== Fixed command protocol
J request(J v) {
    auto cmd = v.field("cmd").textOf;
    if (cmd == "speedtest") {
        v.object.remove("cmd");
        auto j = job(v);
        j["cmd"] = cmd;
        return j;
    }
    enforce(cmd == "config_reload" || cmd == "smart_refresh", "unknown command");
    auto r = obj();
    r["cmd"] = cmd;
    return r;
}

void writeAll(Socket s, string data) {
    while (data.length) {
        auto n = s.send(data);
        enforce(n > 0, "send failed");
        data = data[n..$];
    }
}

J frame(Socket s, int timeout) {
    s.setOption(SocketOptionLevel.SOCKET, SocketOption.RCVTIMEO, timeout.seconds);
    char[65536] buf;
    size_t used;
    while (used < buf.length) {
        auto n = s.receive(buf[used..$]);
        enforce(n > 0, "invalid frame");
        auto pos = buf[used..used+n].indexOf('\n');
        if (pos >= 0) return parseJSON(buf[0..used+pos].idup, JSONOptions.strictParsing);
        used += n;
    }
    throw new Exception("invalid frame");
}

Socket unixSocket() {
    return new Socket(AddressFamily.UNIX, SocketType.STREAM);
}

J call(string path, string cmd, J j = J.init) {
    auto s = unixSocket();
    scope (exit) s.close();
    s.connect(new UnixAddress(path));
    if (j.nil) j = obj();
    j["cmd"] = cmd;
    writeAll(s, encode(j) ~ "\n");
    auto v = frame(s, 300);
    enforce(v.field("ok").yes, encode(v.field("error")));
    return v;
}

unittest {
    assertThrown(request(parseJSON(`{"cmd":"shell"}`)));
    request(parseJSON(`{"cmd":"speedtest","kind":"seq_read","directory":"/tmp"}`));
}
