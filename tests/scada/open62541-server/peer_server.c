/*
 * open62541 OPC UA server for the OPC UA client driver's peer tests
 * (engine/drivers/opcua_client/tests/open62541_peer.rs, .github/workflows/opcua-peer.yml).
 *
 * A separate process written against a stack that shares no code with opentag's own (async-opcua): the driver's
 * subscriptions are tested against what this stack answers. Test-only; open62541 is MPL-2.0 and is never linked
 * into opentag (ADR-0007, docs/architecture/oss-reuse.md).
 *
 *   opentag_peer_server --port N [--counter-ms 100] [--many 150]
 *       [--min-publish MS] [--min-sample MS] [--max-items-per-subscription N] [--max-token-lifetime MS]
 *       [--cert cert.der --key key.pem [--trust client.der]... [--user NAME:PASSWORD]]
 *
 * Address space, namespace "urn:opentag:peer" (the line `ready` says its index), string NodeIds:
 *   Bool SByte Byte Int16 UInt16 Int32 UInt32 Int64 UInt64 Float Double String Time  one scalar of each type
 *   Ints (Int32[4]) Doubles (Double[3]) Strings (String[2])                         arrays
 *   Text                                                                            a string
 *   Counter (Int32)                                                                 +1 every --counter-ms
 *   Slow (UInt32)                                                                   minimumSamplingInterval 1000 ms
 *   Many0000 .. Many<N-1> (Int32, value = index)                                    --many nodes
 *
 * With --cert (a certificate whose application URI is urn:open62541.server.application, and its key as DER or as a
 * PEM with line breaks) the server offers every security policy open62541 has (and None), trusts the --trust certificates only,
 * and takes the --user login only; without it, anonymous on policy None.
 *
 * Side channel, one command per line on stdin, one answer line on stdout (`ok ...` or `error ...`); the server writes
 * the value itself, with the source timestamp of that moment (opentag never writes to a server, so the test drives
 * the values through this process instead):
 *   set NODE INTEGER            the node's own integer type (Boolean: 0 or 1)
 *   setd NODE NUMBER            Float or Double
 *   sets NODE TEXT              String (the rest of the line)
 *   seta NODE V1,V2,...         an array of the node's own element type (Int32, Double or String)
 *   quit
 */
#include <open62541/plugin/accesscontrol_default.h>
#include <open62541/plugin/log_stdout.h>
#include <open62541/server.h>
#include <open62541/server_config_default.h>

#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static volatile UA_Boolean running = true;
static UA_UInt16 ns = 0;

static void stop_handler(int sig) { (void)sig; running = false; }

/* --- stdin: a thread reads lines, the server's own loop applies them ----------------------------------------- */

#define QUEUE 256
static char *queue[QUEUE];
static size_t q_head = 0, q_tail = 0;
static pthread_mutex_t q_lock = PTHREAD_MUTEX_INITIALIZER;

static void *stdin_thread(void *arg) {
    (void)arg;
    char buf[8192];
    while(fgets(buf, sizeof(buf), stdin)) {
        buf[strcspn(buf, "\r\n")] = 0;
        if(!buf[0]) continue;
        for(;;) {
            pthread_mutex_lock(&q_lock);
            if((q_tail + 1) % QUEUE != q_head) {
                queue[q_tail] = strdup(buf);
                q_tail = (q_tail + 1) % QUEUE;
                pthread_mutex_unlock(&q_lock);
                break;
            }
            pthread_mutex_unlock(&q_lock);
            struct timespec t = {0, 5 * 1000 * 1000};
            nanosleep(&t, NULL);
        }
    }
    /* stdin closed: the test is gone */
    running = false;
    return NULL;
}

static UA_StatusCode write_value(UA_Server *server, const char *name, const UA_Variant *v) {
    UA_DataValue dv;
    UA_DataValue_init(&dv);
    dv.value = *v;
    dv.hasValue = true;
    dv.sourceTimestamp = UA_DateTime_now();
    dv.hasSourceTimestamp = true;
    return UA_Server_writeDataValue(server, UA_NODEID_STRING(ns, (char *)name), dv);
}

static void say(const char *fmt, const char *a, const char *b) {
    printf(fmt, a, b);
    printf("\n");
    fflush(stdout);
}

static void apply(UA_Server *server, char *line) {
    char *save = NULL;
    char *cmd = strtok_r(line, " ", &save);
    if(!cmd) return;
    if(strcmp(cmd, "quit") == 0) { running = false; return; }
    char *node = strtok_r(NULL, " ", &save);
    char *rest = save ? save : (char *)"";
    if(!node) { say("error %s: no node%s", cmd, ""); return; }
    UA_Variant current;
    UA_Variant_init(&current);
    UA_StatusCode rc = UA_Server_readValue(server, UA_NODEID_STRING(ns, node), &current);
    if(rc != UA_STATUSCODE_GOOD) { say("error %s: %s", node, UA_StatusCode_name(rc)); return; }
    UA_Variant out;
    UA_Variant_init(&out);
    const UA_DataType *t = current.type;
    rc = UA_STATUSCODE_BADTYPEMISMATCH;
    if(strcmp(cmd, "set") == 0 && UA_Variant_isScalar(&current)) {
        long long n = atoll(rest);
        unsigned long long u = strtoull(rest, NULL, 10);
        union { UA_Boolean b; UA_SByte sb; UA_Byte by; UA_Int16 i16; UA_UInt16 u16; UA_Int32 i32; UA_UInt32 u32;
                UA_Int64 i64; UA_UInt64 u64; } val;
        void *p = &val;
        if(t == &UA_TYPES[UA_TYPES_BOOLEAN]) val.b = n != 0;
        else if(t == &UA_TYPES[UA_TYPES_SBYTE]) val.sb = (UA_SByte)n;
        else if(t == &UA_TYPES[UA_TYPES_BYTE]) val.by = (UA_Byte)u;
        else if(t == &UA_TYPES[UA_TYPES_INT16]) val.i16 = (UA_Int16)n;
        else if(t == &UA_TYPES[UA_TYPES_UINT16]) val.u16 = (UA_UInt16)u;
        else if(t == &UA_TYPES[UA_TYPES_INT32]) val.i32 = (UA_Int32)n;
        else if(t == &UA_TYPES[UA_TYPES_UINT32]) val.u32 = (UA_UInt32)u;
        else if(t == &UA_TYPES[UA_TYPES_INT64]) val.i64 = (UA_Int64)n;
        else if(t == &UA_TYPES[UA_TYPES_UINT64]) val.u64 = (UA_UInt64)u;
        else p = NULL;
        if(p) { UA_Variant_setScalarCopy(&out, p, t); rc = write_value(server, node, &out); }
    } else if(strcmp(cmd, "setd") == 0 && UA_Variant_isScalar(&current)) {
        double d = atof(rest);
        if(t == &UA_TYPES[UA_TYPES_DOUBLE]) { UA_Variant_setScalarCopy(&out, &d, t); rc = write_value(server, node, &out); }
        else if(t == &UA_TYPES[UA_TYPES_FLOAT]) { UA_Float f = (UA_Float)d; UA_Variant_setScalarCopy(&out, &f, t); rc = write_value(server, node, &out); }
    } else if(strcmp(cmd, "sets") == 0 && UA_Variant_isScalar(&current) && t == &UA_TYPES[UA_TYPES_STRING]) {
        UA_String s = UA_STRING(rest);
        UA_Variant_setScalarCopy(&out, &s, t);
        rc = write_value(server, node, &out);
    } else if(strcmp(cmd, "seta") == 0 && !UA_Variant_isScalar(&current)) {
        size_t n = current.arrayLength;
        void *arr = UA_Array_new(n, t);
        char *item_save = NULL;
        char *text = strdup(rest);
        char *item = strtok_r(text, ",", &item_save);
        rc = UA_STATUSCODE_GOOD;
        for(size_t i = 0; i < n; i++) {
            if(!item) { rc = UA_STATUSCODE_BADINVALIDARGUMENT; break; }
            if(t == &UA_TYPES[UA_TYPES_INT32]) ((UA_Int32 *)arr)[i] = (UA_Int32)atoll(item);
            else if(t == &UA_TYPES[UA_TYPES_DOUBLE]) ((UA_Double *)arr)[i] = atof(item);
            else if(t == &UA_TYPES[UA_TYPES_STRING]) ((UA_String *)arr)[i] = UA_String_fromChars(item);
            else { rc = UA_STATUSCODE_BADTYPEMISMATCH; break; }
            item = strtok_r(NULL, ",", &item_save);
        }
        free(text);
        if(rc == UA_STATUSCODE_GOOD) {
            UA_Variant_setArray(&out, arr, n, t); /* the variant owns arr now */
            rc = write_value(server, node, &out);
            UA_Variant_clear(&out);
            UA_Variant_clear(&current);
            say("ok %s%s", node, "");
            return;
        }
        UA_Array_delete(arr, n, t);
    }
    UA_Variant_clear(&out);
    UA_Variant_clear(&current);
    if(rc == UA_STATUSCODE_GOOD) say("ok %s%s", node, "");
    else say("error %s: %s", node, UA_StatusCode_name(rc));
}

static void drain(UA_Server *server, void *data) {
    (void)data;
    for(;;) {
        pthread_mutex_lock(&q_lock);
        char *line = NULL;
        if(q_head != q_tail) { line = queue[q_head]; q_head = (q_head + 1) % QUEUE; }
        pthread_mutex_unlock(&q_lock);
        if(!line) return;
        apply(server, line);
        free(line);
    }
}

static void tick(UA_Server *server, void *data) {
    static UA_Int32 n = 0;
    (void)data;
    n++;
    UA_Variant v;
    UA_Variant_setScalar(&v, &n, &UA_TYPES[UA_TYPES_INT32]);
    write_value(server, "Counter", &v);
}

/* --- address space ------------------------------------------------------------------------------------------- */

static void add_var(UA_Server *server, const char *name, const UA_Variant *value, UA_Double min_sampling) {
    UA_VariableAttributes a = UA_VariableAttributes_default;
    a.displayName = UA_LOCALIZEDTEXT("en-US", (char *)name);
    a.dataType = value->type->typeId;
    a.valueRank = UA_Variant_isScalar(value) ? UA_VALUERANK_SCALAR : UA_VALUERANK_ONE_DIMENSION;
    a.accessLevel = UA_ACCESSLEVELMASK_READ;
    a.minimumSamplingInterval = min_sampling;
    UA_Variant_copy(value, &a.value);
    if(!UA_Variant_isScalar(value)) {
        a.arrayDimensionsSize = 1;
        a.arrayDimensions = (UA_UInt32 *)UA_Array_new(1, &UA_TYPES[UA_TYPES_UINT32]);
        a.arrayDimensions[0] = (UA_UInt32)value->arrayLength;
    }
    UA_StatusCode rc = UA_Server_addVariableNode(server, UA_NODEID_STRING(ns, (char *)name),
        UA_NODEID_NUMERIC(0, UA_NS0ID_OBJECTSFOLDER), UA_NODEID_NUMERIC(0, UA_NS0ID_ORGANIZES),
        UA_QUALIFIEDNAME(ns, (char *)name), UA_NODEID_NUMERIC(0, UA_NS0ID_BASEDATAVARIABLETYPE), a, NULL, NULL);
    if(rc != UA_STATUSCODE_GOOD) { fprintf(stderr, "cannot add %s: %s\n", name, UA_StatusCode_name(rc)); exit(1); }
    /* (the display name and the dimensions' owner is `a` only in part: clear what this function allocated) */
    UA_Variant_clear(&a.value);
    UA_Array_delete(a.arrayDimensions, a.arrayDimensionsSize, &UA_TYPES[UA_TYPES_UINT32]);
}

#define SCALAR(NAME, CTYPE, TYPEID, VALUE) \
    do { CTYPE v_ = (VALUE); UA_Variant var_; UA_Variant_setScalar(&var_, &v_, &UA_TYPES[TYPEID]); \
         add_var(server, NAME, &var_, 0); } while(0)

static void build(UA_Server *server, size_t many, UA_Int32 counter_ms) {
    ns = UA_Server_addNamespace(server, "urn:opentag:peer");
    SCALAR("Bool", UA_Boolean, UA_TYPES_BOOLEAN, true);
    SCALAR("SByte", UA_SByte, UA_TYPES_SBYTE, -5);
    SCALAR("Byte", UA_Byte, UA_TYPES_BYTE, 200);
    SCALAR("Int16", UA_Int16, UA_TYPES_INT16, -1234);
    SCALAR("UInt16", UA_UInt16, UA_TYPES_UINT16, 54321);
    SCALAR("Int32", UA_Int32, UA_TYPES_INT32, -123456);
    SCALAR("UInt32", UA_UInt32, UA_TYPES_UINT32, 4000000000u);
    SCALAR("Int64", UA_Int64, UA_TYPES_INT64, -9000000000000LL);
    SCALAR("UInt64", UA_UInt64, UA_TYPES_UINT64, 9000000000000ULL);
    SCALAR("Float", UA_Float, UA_TYPES_FLOAT, 1.5f);
    SCALAR("Double", UA_Double, UA_TYPES_DOUBLE, 2.25);
    SCALAR("Time", UA_DateTime, UA_TYPES_DATETIME, UA_DATETIME_UNIX_EPOCH + 1767323045LL * UA_DATETIME_SEC);
    SCALAR("Counter", UA_Int32, UA_TYPES_INT32, 0);
    {
        UA_String s = UA_STRING("hello peer");
        UA_Variant v;
        UA_Variant_setScalar(&v, &s, &UA_TYPES[UA_TYPES_STRING]);
        add_var(server, "String", &v, 0);
        UA_String t = UA_STRING("Pumpe 7: Grenzwert überschritten"); /* UTF-8 */
        UA_Variant_setScalar(&v, &t, &UA_TYPES[UA_TYPES_STRING]);
        add_var(server, "Text", &v, 0);
    }
    {
        UA_Int32 ints[4] = {10, 20, 30, 40};
        UA_Variant v;
        UA_Variant_setArray(&v, ints, 4, &UA_TYPES[UA_TYPES_INT32]);
        add_var(server, "Ints", &v, 0);
        UA_Double ds[3] = {0.5, 1.5, 2.5};
        UA_Variant_setArray(&v, ds, 3, &UA_TYPES[UA_TYPES_DOUBLE]);
        add_var(server, "Doubles", &v, 0);
        UA_String ss[2] = {UA_STRING("alpha"), UA_STRING("beta")};
        UA_Variant_setArray(&v, ss, 2, &UA_TYPES[UA_TYPES_STRING]);
        add_var(server, "Strings", &v, 0);
    }
    {
        UA_UInt32 slow = 1;
        UA_Variant v;
        UA_Variant_setScalar(&v, &slow, &UA_TYPES[UA_TYPES_UINT32]);
        add_var(server, "Slow", &v, 1000.0);
    }
    for(size_t i = 0; i < many; i++) {
        char name[32];
        snprintf(name, sizeof(name), "Many%04zu", i);
        UA_Int32 n = (UA_Int32)i;
        UA_Variant v;
        UA_Variant_setScalar(&v, &n, &UA_TYPES[UA_TYPES_INT32]);
        add_var(server, name, &v, 0);
    }
    if(counter_ms > 0)
        UA_Server_addRepeatedCallback(server, tick, NULL, counter_ms, NULL);
    UA_Server_addRepeatedCallback(server, drain, NULL, 10, NULL);
}

/* --- arguments ----------------------------------------------------------------------------------------------- */

static UA_ByteString load(const char *path) {
    UA_ByteString b = UA_BYTESTRING_NULL;
    FILE *f = fopen(path, "rb");
    if(!f) { fprintf(stderr, "cannot open %s\n", path); exit(2); }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    UA_ByteString_allocBuffer(&b, (size_t)n);
    if(fread(b.data, 1, (size_t)n, f) != (size_t)n) { fprintf(stderr, "cannot read %s\n", path); exit(2); }
    fclose(f);
    return b;
}

int main(int argc, char **argv) {
    unsigned port = 4840, counter_ms = 100, many = 150, min_publish = 0, min_sample = 0, per_sub = 0, token_ms = 0;
    const char *cert = NULL, *key = NULL, *user = NULL;
    const char *trust[16];
    size_t trusted = 0;
    for(int i = 1; i + 1 < argc; i += 2) {
        const char *k = argv[i], *v = argv[i + 1];
        if(!strcmp(k, "--port")) port = (unsigned)atoi(v);
        else if(!strcmp(k, "--counter-ms")) counter_ms = (unsigned)atoi(v);
        else if(!strcmp(k, "--many")) many = (unsigned)atoi(v);
        else if(!strcmp(k, "--min-publish")) min_publish = (unsigned)atoi(v);
        else if(!strcmp(k, "--min-sample")) min_sample = (unsigned)atoi(v);
        else if(!strcmp(k, "--max-items-per-subscription")) per_sub = (unsigned)atoi(v);
        else if(!strcmp(k, "--max-token-lifetime")) token_ms = (unsigned)atoi(v);
        else if(!strcmp(k, "--cert")) cert = v;
        else if(!strcmp(k, "--key")) key = v;
        else if(!strcmp(k, "--user")) user = v;
        else if(!strcmp(k, "--trust") && trusted < 16) trust[trusted++] = v;
        else { fprintf(stderr, "unknown argument %s\n", k); return 2; }
    }
    signal(SIGINT, stop_handler);
    signal(SIGTERM, stop_handler);

    UA_Server *server = UA_Server_new();
    UA_ServerConfig *config = UA_Server_getConfig(server);
    UA_StatusCode rc;
    UA_UsernamePasswordLogin login;
    if(cert && key) {
        UA_ByteString c = load(cert), k = load(key);
        UA_ByteString list[16];
        for(size_t i = 0; i < trusted; i++) list[i] = load(trust[i]);
        rc = UA_ServerConfig_setDefaultWithSecurityPolicies(config, (UA_UInt16)port, &c, &k, list, trusted, NULL, 0, NULL, 0);
        if(user) {
            char *colon = strchr(user, ':');
            if(!colon) { fprintf(stderr, "--user NAME:PASSWORD\n"); return 2; }
            *colon = 0;
            login.username = UA_STRING((char *)user);
            login.password = UA_STRING(colon + 1);
            if(rc == UA_STATUSCODE_GOOD) rc = UA_AccessControl_default(config, false, NULL, 1, &login);
        }
    } else {
        rc = UA_ServerConfig_setMinimal(config, (UA_UInt16)port, NULL);
    }
    if(rc != UA_STATUSCODE_GOOD) { fprintf(stderr, "configuration: %s\n", UA_StatusCode_name(rc)); return 1; }
    if(min_publish) config->publishingIntervalLimits.min = min_publish;
    if(min_sample) config->samplingIntervalLimits.min = min_sample;
    if(per_sub) config->maxMonitoredItemsPerSubscription = per_sub;
    if(token_ms) config->maxSecurityTokenLifetime = token_ms;
    config->maxSessionTimeout = 60000;
    config->maxNotificationsPerPublish = 1000;
    config->maxSubscriptionsPerSession = 10;

    build(server, many, (UA_Int32)counter_ms);
    rc = UA_Server_run_startup(server);
    if(rc != UA_STATUSCODE_GOOD) { fprintf(stderr, "startup: %s\n", UA_StatusCode_name(rc)); return 1; }
    pthread_t th;
    pthread_create(&th, NULL, stdin_thread, NULL);
    pthread_detach(th);
    printf("ready port=%u ns=%u\n", port, (unsigned)ns);
    fflush(stdout);
    while(running)
        UA_Server_run_iterate(server, true);
    UA_Server_run_shutdown(server);
    UA_Server_delete(server);
    return 0;
}
