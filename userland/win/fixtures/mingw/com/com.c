/*
 * Test program for the COM runtime in the FoddiOS Windows subsystem:
 * apartments, an in-process server registered in the registry
 * (comserver.dll), class objects registered by the program, the global
 * interface table, IMalloc, GUID strings, BSTR, VARIANT and SAFEARRAY.
 * Built by MinGW-w64 GCC; runs unmodified on Windows. The boot test checks
 * its output and its exit code (61).
 */
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>
#include <objbase.h>
#include <oleauto.h>
#include "counter.h"

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s (error %lu)\n", what, GetLastError());
        ok = 0;
    }
}

static void hcheck(HRESULT hr, HRESULT want, const char *what) {
    if (hr != want) {
        printf("FAILED: %s (0x%08lx, wanted 0x%08lx)\n", what, (unsigned long)hr, (unsigned long)want);
        ok = 0;
    }
}

/* comserver.dll's self-registration, as regsvr32 does it. */
static HRESULT server_call(const char *name) {
    char path[MAX_PATH];
    GetModuleFileNameA(NULL, path, MAX_PATH);
    char *slash = strrchr(path, '\\');
    strcpy(slash ? slash + 1 : path, "comserver.dll");
    HMODULE m = LoadLibraryA(path);
    if (!m) return HRESULT_FROM_WIN32(GetLastError());
    HRESULT(WINAPI * f)(void) = (HRESULT(WINAPI *)(void))GetProcAddress(m, name);
    return f ? f() : E_FAIL;
}

/* A class of the program's own, registered with CoRegisterClassObject. */
static const GUID CLSID_Local = {0xf0dd1000, 0x0003, 0x4f0d, {0x8d, 0x10, 0, 0, 0, 0, 0, 0x01}};
static LONG local_created;

static HRESULT STDMETHODCALLTYPE local_query(IClassFactory *self, REFIID iid, void **out) {
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_IClassFactory)) {
        *out = self;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE local_ref(IClassFactory *self) {
    (void)self;
    return 2;
}
/* Creates the server's counter, already at 100. */
static HRESULT STDMETHODCALLTYPE local_create(IClassFactory *self, IUnknown *outer, REFIID iid, void **out) {
    (void)self;
    (void)outer;
    ICounter *c;
    HRESULT hr = CoCreateInstance(&CLSID_FoddiCounter, NULL, CLSCTX_INPROC_SERVER, &IID_ICounter, (void **)&c);
    if (FAILED(hr)) return hr;
    c->lpVtbl->Add(c, 100);
    local_created++;
    hr = c->lpVtbl->QueryInterface(c, iid, out);
    c->lpVtbl->Release(c);
    return hr;
}
static HRESULT STDMETHODCALLTYPE local_lock(IClassFactory *self, BOOL lock) {
    (void)self;
    (void)lock;
    return S_OK;
}
static const IClassFactoryVtbl local_vtbl = {local_query, local_ref, local_ref, local_create, local_lock};
static IClassFactory local_factory = {(IClassFactoryVtbl *)&local_vtbl};

static void com(void) {
    ICounter *c = NULL;
    hcheck(CoCreateInstance(&CLSID_FoddiCounter, NULL, CLSCTX_INPROC_SERVER, &IID_ICounter, (void **)&c),
           CO_E_NOTINITIALIZED, "CoCreateInstance before CoInitialize");
    hcheck(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED), S_OK, "CoInitializeEx");
    hcheck(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED), S_FALSE, "CoInitializeEx again");
    hcheck(CoInitializeEx(NULL, COINIT_MULTITHREADED), RPC_E_CHANGED_MODE, "another apartment type");

    hcheck(server_call("DllRegisterServer"), S_OK, "DllRegisterServer");
    CLSID clsid;
    hcheck(CLSIDFromProgID(L"FoddiOS.Counter.1", &clsid), S_OK, "CLSIDFromProgID");
    check(IsEqualGUID(&clsid, &CLSID_FoddiCounter), "the ProgID's class");
    LPOLESTR progid = NULL;
    hcheck(ProgIDFromCLSID(&CLSID_FoddiCounter, &progid), S_OK, "ProgIDFromCLSID");
    check(progid && !wcscmp(progid, L"FoddiOS.Counter.1"), "the class's ProgID");
    CoTaskMemFree(progid);

    hcheck(CoCreateInstance(&CLSID_FoddiCounter, NULL, CLSCTX_INPROC_SERVER, &IID_ICounter, (void **)&c), S_OK,
           "CoCreateInstance");
    if (!c) return;
    c->lpVtbl->Add(c, 5);
    c->lpVtbl->Add(c, 37);
    LONG value = 0;
    c->lpVtbl->Get(c, &value);
    BSTR name = NULL;
    c->lpVtbl->Name(c, &name);
    printf("the counter from comserver.dll counts %ld, its name is %ls (%u characters)\n", value, name,
           SysStringLen(name));
    SysFreeString(name);
    IUnknown *unk = NULL;
    hcheck(c->lpVtbl->QueryInterface(c, &IID_IUnknown, (void **)&unk), S_OK, "QueryInterface IUnknown");
    void *none = NULL;
    hcheck(c->lpVtbl->QueryInterface(c, &IID_IDispatch, &none), E_NOINTERFACE, "QueryInterface IDispatch");
    check(unk && unk->lpVtbl->Release(unk) == 1, "reference counts");

    IClassFactory *f = NULL;
    hcheck(CoGetClassObject(&CLSID_FoddiCounter, CLSCTX_INPROC_SERVER, NULL, &IID_IClassFactory, (void **)&f), S_OK,
           "CoGetClassObject");
    if (f) {
        hcheck(f->lpVtbl->CreateInstance(f, (IUnknown *)c, &IID_ICounter, &none), CLASS_E_NOAGGREGATION,
               "aggregation is refused");
        f->lpVtbl->Release(f);
    }
    GUID unknown = {0x12345678, 1, 2, {3, 4, 5, 6, 7, 8, 9, 10}};
    hcheck(CoCreateInstance(&unknown, NULL, CLSCTX_INPROC_SERVER, &IID_IUnknown, &none), REGDB_E_CLASSNOTREG,
           "an unregistered class");

    /* A class object of the program's own. */
    DWORD cookie = 0;
    hcheck(CoRegisterClassObject(&CLSID_Local, (IUnknown *)&local_factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
                                 &cookie),
           S_OK, "CoRegisterClassObject");
    ICounter *local = NULL;
    hcheck(CoCreateInstance(&CLSID_Local, NULL, CLSCTX_INPROC_SERVER, &IID_ICounter, (void **)&local), S_OK,
           "CoCreateInstance of a registered class object");
    value = 0;
    if (local) {
        local->lpVtbl->Get(local, &value);
        local->lpVtbl->Release(local);
    }
    check(value == 100 && local_created == 1, "the program's class");
    hcheck(CoRevokeClassObject(cookie), S_OK, "CoRevokeClassObject");
    hcheck(CoCreateInstance(&CLSID_Local, NULL, CLSCTX_INPROC_SERVER, &IID_ICounter, (void **)&local),
           REGDB_E_CLASSNOTREG, "a revoked class");

    /* The global interface table. */
    IGlobalInterfaceTable *git = NULL;
    hcheck(CoCreateInstance(&CLSID_StdGlobalInterfaceTable, NULL, CLSCTX_INPROC_SERVER, &IID_IGlobalInterfaceTable,
                            (void **)&git),
           S_OK, "the global interface table");
    if (git) {
        DWORD gc = 0;
        hcheck(git->lpVtbl->RegisterInterfaceInGlobal(git, (IUnknown *)c, &IID_ICounter, &gc), S_OK,
               "RegisterInterfaceInGlobal");
        ICounter *again = NULL;
        hcheck(git->lpVtbl->GetInterfaceFromGlobal(git, gc, &IID_ICounter, (void **)&again), S_OK,
               "GetInterfaceFromGlobal");
        check(again == c, "the same interface back");
        if (again) again->lpVtbl->Release(again);
        hcheck(git->lpVtbl->RevokeInterfaceFromGlobal(git, gc), S_OK, "RevokeInterfaceFromGlobal");
        git->lpVtbl->Release(git);
    }

    check(c->lpVtbl->Release(c) == 0, "the last Release");
    CoFreeUnusedLibraries();
    printf("COM objects from a DLL server, the program and the global interface table work\n");
}

static void guids_and_memory(void) {
    wchar_t text[40];
    check(StringFromGUID2(&CLSID_FoddiCounter, text, 40) == 39, "StringFromGUID2");
    printf("CLSID %ls\n", text);
    CLSID back;
    hcheck(CLSIDFromString(text, &back), S_OK, "CLSIDFromString");
    check(IsEqualGUID(&back, &CLSID_FoddiCounter), "GUID round trip");
    hcheck(CLSIDFromString(L"{not a guid}", &back), CO_E_CLASSSTRING, "a bad GUID string");
    GUID g1, g2;
    CoCreateGuid(&g1);
    CoCreateGuid(&g2);
    check(!IsEqualGUID(&g1, &g2) && (g1.Data3 >> 12) == 4 && (g1.Data4[0] & 0xc0) == 0x80, "CoCreateGuid");

    IMalloc *m = NULL;
    hcheck(CoGetMalloc(1, &m), S_OK, "CoGetMalloc");
    if (m) {
        void *p = m->lpVtbl->Alloc(m, 100);
        check(p && m->lpVtbl->GetSize(m, p) >= 100 && m->lpVtbl->DidAlloc(m, p) == 1, "IMalloc");
        m->lpVtbl->Free(m, p);
    }
}

static void automation(void) {
    BSTR b = SysAllocString(L"ciao");
    check(SysStringLen(b) == 4 && SysStringByteLen(b) == 8 && ((DWORD *)b)[-1] == 8, "SysAllocString");
    BSTR z = SysAllocStringLen(L"a\0b", 3);
    check(SysStringLen(z) == 3 && z[1] == 0 && z[2] == 'b' && z[3] == 0, "a BSTR with a NUL inside");
    check(SysReAllocString(&b, L"arrivederci") && SysStringLen(b) == 11, "SysReAllocString");
    SysFreeString(z);
    SysFreeString(NULL);

    VARIANT v, w;
    VariantInit(&v);
    VariantInit(&w);
    v.vt = VT_I4;
    v.lVal = 42;
    hcheck(VariantChangeType(&w, &v, 0, VT_BSTR), S_OK, "I4 to BSTR");
    check(w.vt == VT_BSTR && !wcscmp(w.bstrVal, L"42"), "42 as text");
    VariantClear(&w);
    v.vt = VT_R8;
    v.dblVal = 3.5;
    hcheck(VariantChangeTypeEx(&w, &v, 0x0409, 0, VT_BSTR), S_OK, "R8 to BSTR");
    char en[16], it[16];
    WideCharToMultiByte(CP_UTF8, 0, w.bstrVal, -1, en, 16, NULL, NULL);
    VariantClear(&w);
    hcheck(VariantChangeTypeEx(&w, &v, 0x0410, 0, VT_BSTR), S_OK, "R8 to BSTR in Italian");
    WideCharToMultiByte(CP_UTF8, 0, w.bstrVal, -1, it, 16, NULL, NULL);
    VariantClear(&w);
    printf("3.5 as text: %s in English, %s in Italian\n", en, it);
    hcheck(VariantChangeType(&v, &v, 0, VT_I4), S_OK, "R8 to I4 in place");
    check(v.vt == VT_I4 && v.lVal == 4, "3.5 rounds to 4 (to even)");

    v.vt = VT_BSTR;
    v.bstrVal = SysAllocString(L"1234");
    hcheck(VariantChangeType(&w, &v, 0, VT_I2), S_OK, "BSTR to I2");
    check(w.vt == VT_I2 && w.iVal == 1234, "1234 from text");
    VariantClear(&v);
    v.vt = VT_BSTR;
    v.bstrVal = SysAllocString(L"70000");
    hcheck(VariantChangeType(&w, &v, 0, VT_I2), DISP_E_OVERFLOW, "70000 does not fit in I2");
    VariantClear(&v);
    v.vt = VT_BSTR;
    v.bstrVal = SysAllocString(L"abc");
    hcheck(VariantChangeType(&w, &v, 0, VT_I4), DISP_E_TYPEMISMATCH, "text that is not a number");
    hcheck(VariantCopy(&w, &v), S_OK, "VariantCopy");
    check(w.vt == VT_BSTR && w.bstrVal != v.bstrVal && !wcscmp(w.bstrVal, L"abc"), "a copied string");
    VariantClear(&v);
    VariantClear(&w);
    v.vt = VT_BOOL;
    v.boolVal = VARIANT_TRUE;
    hcheck(VariantChangeType(&w, &v, 0, VT_I4), S_OK, "BOOL to I4");
    check(w.lVal == -1, "TRUE is -1");

    /* SAFEARRAY: a vector of five LONGs from index 1. */
    SAFEARRAY *sa = SafeArrayCreateVector(VT_I4, 1, 5);
    check(sa && SafeArrayGetDim(sa) == 1 && SafeArrayGetElemsize(sa) == 4, "SafeArrayCreateVector");
    for (LONG i = 1; i <= 5; i++) {
        LONG x = i * 10;
        SafeArrayPutElement(sa, &i, &x);
    }
    LONG lo = 0, hi = 0, idx = 6, x = 0;
    SafeArrayGetLBound(sa, 1, &lo);
    SafeArrayGetUBound(sa, 1, &hi);
    hcheck(SafeArrayGetElement(sa, &idx, &x), DISP_E_BADINDEX, "an index outside the array");
    LONG *data = NULL, sum = 0;
    hcheck(SafeArrayAccessData(sa, (void **)&data), S_OK, "SafeArrayAccessData");
    for (int i = 0; i < 5; i++) sum += data[i];
    hcheck(SafeArrayDestroy(sa), DISP_E_ARRAYISLOCKED, "a locked array is not destroyed");
    SafeArrayUnaccessData(sa);
    SAFEARRAYBOUND nb = {8, 1};
    hcheck(SafeArrayRedim(sa, &nb), S_OK, "SafeArrayRedim");
    SafeArrayGetUBound(sa, 1, &hi);
    idx = 5;
    SafeArrayGetElement(sa, &idx, &x);
    VARTYPE vt = 0;
    SafeArrayGetVartype(sa, &vt);
    printf("array %ld..%ld, sum %ld, element 5 still %ld, type %u\n", lo, hi, sum, x, vt);

    /* In a VARIANT, copied and cleared. */
    v.vt = VT_ARRAY | VT_I4;
    v.parray = sa;
    hcheck(VariantCopy(&w, &v), S_OK, "VariantCopy of an array");
    check(w.parray != sa, "the copy has its own array");
    VariantClear(&w);
    VariantClear(&v);

    /* Two dimensions: 2 x 3. */
    SAFEARRAYBOUND two[2] = {{2, 0}, {3, 10}};
    sa = SafeArrayCreate(VT_I4, 2, two);
    SafeArrayGetLBound(sa, 2, &lo);
    SafeArrayGetUBound(sa, 1, &hi);
    LONG at[2] = {12, 1}; /* rightmost dimension first */
    x = 77;
    hcheck(SafeArrayPutElement(sa, at, &x), S_OK, "an element of a 2-D array");
    SafeArrayAccessData(sa, (void **)&data);
    check(lo == 10 && hi == 1 && data[1 + 2 * 2] == 77, "2-D bounds and layout");
    SafeArrayUnaccessData(sa);
    SafeArrayDestroy(sa);

    /* Strings in an array are copies. */
    sa = SafeArrayCreateVector(VT_BSTR, 0, 2);
    idx = 1;
    hcheck(SafeArrayPutElement(sa, &idx, b), S_OK, "a BSTR element");
    BSTR got = NULL;
    SafeArrayGetElement(sa, &idx, &got);
    check(got && got != b && !wcscmp(got, L"arrivederci"), "BSTR elements are copied");
    SysFreeString(got);
    SafeArrayDestroy(sa);
    SysFreeString(b);
    printf("BSTR, VARIANT and SAFEARRAY work\n");
}

int main(void) {
    com();
    guids_and_memory();
    automation();
    hcheck(server_call("DllUnregisterServer"), S_OK, "DllUnregisterServer");
    CLSID gone;
    hcheck(CLSIDFromProgID(L"FoddiOS.Counter.1", &gone), CO_E_CLASSSTRING, "the ProgID is gone");
    CoUninitialize();
    CoUninitialize();
    if (ok) printf("All COM checks passed\n");
    return ok ? 61 : 1;
}
