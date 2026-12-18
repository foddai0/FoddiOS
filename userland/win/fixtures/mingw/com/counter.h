/*
 * The interface of the test COM server comserver.dll: a counter.
 */
#ifndef COUNTER_H
#define COUNTER_H
#include <windows.h>
#include <oleauto.h>

/* {F0DD1000-0001-4F0D-8D10-000000000001} */
static const GUID CLSID_FoddiCounter = {0xf0dd1000, 0x0001, 0x4f0d, {0x8d, 0x10, 0, 0, 0, 0, 0, 0x01}};
/* {F0DD1000-0002-4F0D-8D10-000000000001} */
static const GUID IID_ICounter = {0xf0dd1000, 0x0002, 0x4f0d, {0x8d, 0x10, 0, 0, 0, 0, 0, 0x01}};

typedef struct ICounter ICounter;
typedef struct ICounterVtbl {
    HRESULT(STDMETHODCALLTYPE *QueryInterface)(ICounter *self, REFIID iid, void **out);
    ULONG(STDMETHODCALLTYPE *AddRef)(ICounter *self);
    ULONG(STDMETHODCALLTYPE *Release)(ICounter *self);
    HRESULT(STDMETHODCALLTYPE *Add)(ICounter *self, LONG amount);
    HRESULT(STDMETHODCALLTYPE *Get)(ICounter *self, LONG *value);
    HRESULT(STDMETHODCALLTYPE *Name)(ICounter *self, BSTR *name);
} ICounterVtbl;
struct ICounter {
    const ICounterVtbl *lpVtbl;
};
#endif
