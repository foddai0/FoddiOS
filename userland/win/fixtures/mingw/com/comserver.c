/*
 * A small in-process COM server for the FoddiOS COM tests: one class, a
 * counter, with its class factory, DllGetClassObject, DllCanUnloadNow and
 * self-registration under HKEY_CURRENT_USER\Software\Classes.
 * Built by MinGW-w64 GCC; works unmodified on Windows.
 */
#include <stdio.h>
#include <windows.h>
#include <oleauto.h>
#include <olectl.h>
#include "counter.h"

static HMODULE self_module;
static LONG objects, locks;

typedef struct {
    ICounter itf;
    LONG refs;
    LONG value;
} Counter;

static HRESULT STDMETHODCALLTYPE counter_query(ICounter *self, REFIID iid, void **out) {
    if (!out) return E_POINTER;
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_ICounter)) {
        *out = self;
        self->lpVtbl->AddRef(self);
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE counter_add_ref(ICounter *self) {
    return InterlockedIncrement(&((Counter *)self)->refs);
}

static ULONG STDMETHODCALLTYPE counter_release(ICounter *self) {
    LONG n = InterlockedDecrement(&((Counter *)self)->refs);
    if (n == 0) {
        HeapFree(GetProcessHeap(), 0, self);
        InterlockedDecrement(&objects);
    }
    return n;
}

static HRESULT STDMETHODCALLTYPE counter_add(ICounter *self, LONG amount) {
    ((Counter *)self)->value += amount;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE counter_get(ICounter *self, LONG *value) {
    if (!value) return E_POINTER;
    *value = ((Counter *)self)->value;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE counter_name(ICounter *self, BSTR *name) {
    (void)self;
    if (!name) return E_POINTER;
    *name = SysAllocString(L"Counter");
    return *name ? S_OK : E_OUTOFMEMORY;
}

static const ICounterVtbl counter_vtbl = {counter_query, counter_add_ref, counter_release,
                                          counter_add,   counter_get,     counter_name};

/* The class factory: one static object. */
static HRESULT STDMETHODCALLTYPE factory_query(IClassFactory *self, REFIID iid, void **out) {
    if (!out) return E_POINTER;
    if (IsEqualGUID(iid, &IID_IUnknown) || IsEqualGUID(iid, &IID_IClassFactory)) {
        *out = self;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE factory_add_ref(IClassFactory *self) {
    (void)self;
    return 2;
}

static ULONG STDMETHODCALLTYPE factory_release(IClassFactory *self) {
    (void)self;
    return 1;
}

static HRESULT STDMETHODCALLTYPE factory_create(IClassFactory *self, IUnknown *outer, REFIID iid, void **out) {
    (void)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (outer) return CLASS_E_NOAGGREGATION;
    Counter *c = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof *c);
    if (!c) return E_OUTOFMEMORY;
    c->itf.lpVtbl = &counter_vtbl;
    c->refs = 1;
    InterlockedIncrement(&objects);
    HRESULT hr = counter_query(&c->itf, iid, out);
    counter_release(&c->itf);
    return hr;
}

static HRESULT STDMETHODCALLTYPE factory_lock(IClassFactory *self, BOOL lock) {
    (void)self;
    if (lock)
        InterlockedIncrement(&locks);
    else
        InterlockedDecrement(&locks);
    return S_OK;
}

static const IClassFactoryVtbl factory_vtbl = {factory_query, factory_add_ref, factory_release, factory_create,
                                               factory_lock};
static IClassFactory factory = {(IClassFactoryVtbl *)&factory_vtbl};

HRESULT WINAPI DllGetClassObject(REFCLSID clsid, REFIID iid, void **out) {
    if (!IsEqualGUID(clsid, &CLSID_FoddiCounter)) return CLASS_E_CLASSNOTAVAILABLE;
    return factory_query(&factory, iid, out);
}

HRESULT WINAPI DllCanUnloadNow(void) {
    return objects == 0 && locks == 0 ? S_OK : S_FALSE;
}

/* Writes a string value; `name` NULL is the key's default value. */
static LONG set_text(HKEY root, const char *key, const char *name, const char *value) {
    HKEY k;
    LONG r = RegCreateKeyExA(root, key, 0, NULL, 0, KEY_WRITE, NULL, &k, NULL);
    if (r) return r;
    r = RegSetValueExA(k, name, 0, REG_SZ, (const BYTE *)value, (DWORD)strlen(value) + 1);
    RegCloseKey(k);
    return r;
}

#define CLSID_KEY "Software\\Classes\\CLSID\\{F0DD1000-0001-4F0D-8D10-000000000001}"

HRESULT WINAPI DllRegisterServer(void) {
    char path[MAX_PATH];
    GetModuleFileNameA(self_module, path, MAX_PATH);
    if (set_text(HKEY_CURRENT_USER, CLSID_KEY, NULL, "FoddiOS test counter") ||
        set_text(HKEY_CURRENT_USER, CLSID_KEY "\\InprocServer32", NULL, path) ||
        set_text(HKEY_CURRENT_USER, CLSID_KEY "\\InprocServer32", "ThreadingModel", "Both") ||
        set_text(HKEY_CURRENT_USER, CLSID_KEY "\\ProgID", NULL, "FoddiOS.Counter.1") ||
        set_text(HKEY_CURRENT_USER, "Software\\Classes\\FoddiOS.Counter.1\\CLSID", NULL,
                 "{F0DD1000-0001-4F0D-8D10-000000000001}"))
        return SELFREG_E_CLASS;
    return S_OK;
}

HRESULT WINAPI DllUnregisterServer(void) {
    RegDeleteTreeA(HKEY_CURRENT_USER, CLSID_KEY);
    RegDeleteTreeA(HKEY_CURRENT_USER, "Software\\Classes\\FoddiOS.Counter.1");
    return S_OK;
}

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, LPVOID reserved) {
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) self_module = module;
    return TRUE;
}
