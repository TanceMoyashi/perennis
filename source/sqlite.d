module sqlite;
import etc.c.sqlite3, jsonwriter;

// ===== Connections
final class DB {
    private sqlite3* handle;
    this(string path, bool ro = false) {
        enforce(!path.canFind('\0'), "invalid path");
        if (ro && sqlite3_open_v2(path.toStringz, &handle, SQLITE_OPEN_READONLY, null) != SQLITE_OK) {
            close();
            ro = false;
        }
        if (!ro) check(sqlite3_open(path.toStringz, &handle));
        batch("PRAGMA busy_timeout=5000;");
    }

    void close() {
        if (handle) sqlite3_close(handle);
        handle = null;
    }
    ~this() {
        close();
    }

    void check(int rc) {
        if (rc != SQLITE_OK) throw new Exception(sqlite3_errmsg(handle).fromStringz.idup);
    }

    void batch(string sql) {
        check(sqlite3_exec(handle, sql.toStringz, null, null, null));
    }

    // ===== Bound statements and named rows
    J[] rows(A...)(string sql, A args) {
        J[A.length] values;
        foreach (i, a; args) values[i] = J(a);
        return query(sql, values[]);
    }

    private J[] query(string sql, scope J[] values) {
        sqlite3_stmt* st;
        check(sqlite3_prepare_v2(handle, sql.toStringz, -1, &st, null));
        scope (exit) sqlite3_finalize(st);
        enforce(sqlite3_bind_parameter_count(st) == values.length, "wrong parameter count");
        foreach (i, v; values) {
            int n = cast(int) i + 1;
            int rc;
            switch (v.type) {
            case JSONType.string:
                rc = sqlite3_bind_text(st, n, v.str.toStringz, cast(int) v.str.length, SQLITE_TRANSIENT);
                break;
            case JSONType.float_:
                rc = sqlite3_bind_double(st, n, v.floating);
                break;
            case JSONType.null_:
                rc = sqlite3_bind_null(st, n);
                break;
            case JSONType.true_:
            case JSONType.false_:
                rc = sqlite3_bind_int(st, n, v.yes);
                break;
            default:
                enforce(!v.integerOnly.nil, "integer overflow");
                rc = sqlite3_bind_int64(st, n, v.num);
            }
            check(rc);
        }
        J[] result;
        int rc;
        while ((rc = sqlite3_step(st)) == SQLITE_ROW) {
            auto row = obj();
            foreach (i; 0..sqlite3_column_count(st)) {
                auto k = sqlite3_column_name(st, i).fromStringz.idup;
                J v;
                switch (sqlite3_column_type(st, i)) {
                case SQLITE_INTEGER:
                    v = sqlite3_column_int64(st, i);
                    break;
                case SQLITE_FLOAT:
                    v = sqlite3_column_double(st, i);
                    break;
                case SQLITE3_TEXT:
                    v = (cast(const(char)*) sqlite3_column_text(st, i))[0..sqlite3_column_bytes(st, i)].idup;
                    break;
                default:
                    break;
                }
                row[k] = v;
            }
            result ~= row;
        }
        if (rc != SQLITE_DONE) check(rc);
        return result;
    }

    J scalar(A...)(string sql, A args) {
        auto r = rows(sql, args);
        return r.length ? r[0].object.values[0] : J.init;
    }
}
