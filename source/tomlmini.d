module tomlmini;
import jsonwriter, std.ascii, std.regex;

// ===== Tokenizer for configuration tables and dotted keys
private struct Parser {
    string s;
    bool[string] declared;
    bool take(char c) {
        if (!s.length || s[0] != c) return false;
        s = s[1..$];
        return true;
    }

    void spaces() {
        while (take(' ') || take('\t')) {
        }
    }

    void skip() {
        spaces();
        if (take('#')) while (s.length && s[0] != '\n') s = s[1..$];
    }

    string quoted() {
        char q = s[0];
        s = s[1..$];
        bool multi = s.length >= 2 && s[0] == q && s[1] == q;
        if (multi) {
            s = s[2..$];
            take('\n');
        }
        char[] value;
        while (s.length) {
            char c = s[0];
            s = s[1..$];
            if (c == q) {
                if (!multi) return value.idup;
                if (s.length >= 2 && s[0] == q && s[1] == q) {
                    s = s[2..$];
                    foreach (i; 0..2) if (take(q)) value ~= q;
                    return value.idup;
                }
            }
            enforce((c >= 32 && c != 127) || c == '\t' || (multi && c == '\n'), "invalid string");
            if (q == '\'' || c != '\\') {
                value ~= c;
                continue;
            }
            if (multi) {
                spaces();
                if (take('\n')) {
                    do {
                        spaces();
                    } while (take('\n'));
                    continue;
                }
            }
            enforce(s.length, "invalid escape");
            char esc = s[0];
            s = s[1..$];
            switch (esc) {
            case 'b':
                value ~= '\b';
                break;
            case 't':
                value ~= '\t';
                break;
            case 'n':
                value ~= '\n';
                break;
            case 'f':
                value ~= '\f';
                break;
            case 'r':
                value ~= '\r';
                break;
            case '"':
            case '\\':
                value ~= esc;
                break;
            case 'u':
            case 'U':
                auto n = esc == 'u' ? 4 : 8;
                enforce(s.length >= n && s[0..n].all!isHexDigit, "invalid unicode escape");
                auto cp = to!uint(s[0..n], 16);
                enforce(cp <= 0x10ffff && (cp < 0xd800 || cp > 0xdfff), "invalid codepoint");
                value ~= cast(dchar) cp;
                s = s[n..$];
                break;
            default:
                throw new Exception("invalid escape");
            }
        }
        throw new Exception("unterminated string");
    }
    string[] keys() {
        string[] result;
        do {
            spaces();
            enforce(s.length, "missing key");
            if (s[0] == '"' || s[0] == '\'') result ~= quoted();
            else {
                auto tail = s;
                while (s.length && (isAlphaNum(s[0]) || s[0] == '_' || s[0] == '-')) s = s[1..$];
                enforce(tail.length > s.length, "invalid key");
                result ~= tail[0..$-s.length];
            }
            spaces();
        } while (take('.'));
        return result;
    }

    ref J table(return ref J root, string[] path) {
        auto current = &root;
        foreach (k; path) {
            if (k !in current.object)(*current)[k] = obj();
            enforce((*current)[k].type == JSONType.object, "invalid table");
            current = &(*current)[k];
        }
        return *current;
    }

    void assign(ref J root) {
        auto path = keys();
        enforce(take('='), "expected =");
        spaces();
        auto v = value();
        if (path.length == 1) {
            enforce(path[0] !in root.object, "duplicate key");
            root[path[0]] = v;
        } else {
            auto parent = &table(root, path[0..$-1]);
            enforce(path[$-1] !in parent.object, "duplicate key");
            (*parent)[path[$-1]] = v;
        }
    }

    // ===== Scalars and inline tables
    J value() {
        enforce(s.length, "missing value");
        if (s[0] == '"' || s[0] == '\'') return J(quoted());
        if (take('{')) {
            auto v = obj();
            spaces();
            if (!take('}')) {
                do {
                    assign(v);
                    spaces();
                } while (take(','));
                enforce(take('}'), "invalid inline table");
            }
            return v;
        }
        if (take('[')) {
            auto a = arr();
            while (true) {
                do {
                    skip();
                } while (take('\n'));
                if (take(']')) break;
                a.array ~= value();
                spaces();
                if (take(']')) break;
                enforce(take(','), "invalid array");
            }
            return a;
        }
        auto tail = s;
        while (s.length && !" \t\n#,]}".canFind(s[0])) s = s[1..$];
        auto tok = tail[0..$-s.length];
        if (tok == "true" || tok == "false") return J(tok == "true");
        if (tok.length > 2 && tok[0] == '0' && "xob".canFind(tok[1])) {
            auto base = tok[1] == 'x' ? 16 : tok[1] == 'o' ? 8 : 2;
            auto digits = tok[2..$];
            enforce(!digits.startsWith("_") && !digits.endsWith("_") && !digits.canFind("__")
                && digits.all!(c => isHexDigit(c) || c == '_'), "invalid integer");
            return J(to!long(digits.replace("_", ""), base));
        }
        if (["nan", "+nan", "-nan", "inf", "+inf", "-inf"].canFind(tok))
            return J(tok.endsWith("nan") ? double.nan : tok[0] == '-' ? -double.infinity : double.infinity);
        enforce(!tok.matchFirst(regex(`^[+-]?(0|[1-9](_?[0-9])*)(\.[0-9](_?[0-9])*)?([eE][+-]?[0-9](_?[0-9])*)?$`)).empty, "invalid value");
        tok = tok.replace("_", "");
        return tok.indexOfAny(".eE") >= 0 ? J(to!double(tok)) : J(to!long(tok));
    }

    J parse() {
        auto root = obj();
        auto section = &root;
        while (s.length) {
            skip();
            if (!s.length) break;
            if (take('\n')) continue;
            if (take('[')) {
                auto path = keys();
                enforce(take(']'), "invalid header");
                auto id = encode(J(path));
                enforce(id !in declared, "duplicate table");
                declared[id] = true;
                section = &table(root, path);
            } else assign(*section);
            skip();
            enforce(!s.length || take('\n'), "trailing input");
        }
        return root;
    }
}

J parseToml(string s) {
    return Parser(s.replace("\r\n", "\n")).parse();
}
