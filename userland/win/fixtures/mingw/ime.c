/* Text input (ADR-0096): keyboard layouts and ToUnicode for the US and
 * Italian layouts, SendInput through TranslateMessage, the key state,
 * and an IMM32 composition of "èà" delivered as WM_IME_COMPOSITION,
 * WM_IME_CHAR and WM_CHAR. The Text Services Framework is not offered,
 * so programs use IMM32.
 *
 * Exit code 81 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <imm.h>
#include <objbase.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int failures;

#define CHECK(cond, what)                               \
    do {                                                \
        if (!(cond)) {                                  \
            printf("ime.exe: FAILED: %s\n", what);      \
            failures++;                                 \
        }                                               \
    } while (0)

#define HKL_US ((HKL)(ULONG_PTR)0x04090409)
#define HKL_IT ((HKL)(ULONG_PTR)0x04100410)

static WCHAR chars[32];
static int nchars;
static WCHAR ime_chars[8];
static int nime;
static WCHAR result[8];
static int setcontext, started, ended, comp_updates, keydown_char;

static LRESULT CALLBACK proc(HWND w, UINT msg, WPARAM wp, LPARAM lp)
{
    switch (msg) {
    case WM_IME_SETCONTEXT:
        if (wp)
            setcontext++;
        break;
    case WM_IME_STARTCOMPOSITION:
        started++;
        return 0;
    case WM_IME_ENDCOMPOSITION:
        ended++;
        return 0;
    case WM_IME_COMPOSITION:
        if (lp & GCS_RESULTSTR) {
            HIMC c = ImmGetContext(w);
            LONG n = ImmGetCompositionStringW(c, GCS_RESULTSTR, result, sizeof result - 2);
            if (n >= 0)
                result[n / 2] = 0;
            ImmReleaseContext(w, c);
        } else if (lp & GCS_COMPSTR) {
            comp_updates++;
        }
        break;
    case WM_IME_CHAR:
        if (nime < 8)
            ime_chars[nime++] = (WCHAR)wp;
        break;
    case WM_KEYDOWN:
        if (wp == 'A') {
            BYTE keys[256];
            WCHAR c[4] = {0};
            GetKeyboardState(keys);
            if (ToUnicode((UINT)wp, MapVirtualKeyW((UINT)wp, MAPVK_VK_TO_VSC), keys, c, 4, 0) == 1)
                keydown_char = c[0];
        }
        return 0;
    case WM_CHAR:
        if (nchars < 32)
            chars[nchars++] = (WCHAR)wp;
        return 0;
    }
    return DefWindowProcW(w, msg, wp, lp);
}

static void pump(void)
{
    MSG m;
    for (int i = 0; i < 3; i++) {
        while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        Sleep(10);
    }
}

static WCHAR to_unicode(UINT vk, int shift, int altgr, HKL hkl)
{
    BYTE keys[256];
    WCHAR out[4] = {0};
    memset(keys, 0, sizeof keys);
    if (shift)
        keys[VK_SHIFT] = 0x80;
    if (altgr)
        keys[VK_CONTROL] = keys[VK_MENU] = 0x80;
    int n = ToUnicodeEx(vk, MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC, hkl), keys, out, 4, 0, hkl);
    return n == 1 ? out[0] : 0;
}

static void layout_checks(void)
{
    CHECK(to_unicode(VK_OEM_1, 0, 0, HKL_IT) == 0xe8, "the Italian layout's VK_OEM_1 is e grave");
    CHECK(to_unicode(VK_OEM_1, 1, 0, HKL_IT) == 0xe9, "with Shift, e acute");
    CHECK(to_unicode(VK_OEM_7, 0, 0, HKL_IT) == 0xe0, "VK_OEM_7 is a grave");
    CHECK(to_unicode(VK_OEM_3, 0, 1, HKL_IT) == '@', "AltGr with VK_OEM_3 is @");
    CHECK(to_unicode(VK_OEM_1, 0, 0, HKL_US) == ';', "the US layout's VK_OEM_1 is ;");
    CHECK(to_unicode('A', 0, 0, HKL_IT) == 'a' && to_unicode('A', 1, 0, HKL_IT) == 'A', "letters");
    CHECK(to_unicode('2', 1, 0, HKL_IT) == '"' && to_unicode('2', 1, 0, HKL_US) == '@', "Shift with 2");
    CHECK(VkKeyScanExW(0xe8, HKL_IT) == VK_OEM_1, "VkKeyScanEx of e grave");
    CHECK(VkKeyScanExW(0xe9, HKL_IT) == (0x100 | VK_OEM_1), "VkKeyScanEx of e acute");
    CHECK(VkKeyScanExW('@', HKL_IT) == (0x600 | VK_OEM_3), "VkKeyScanEx of @ (AltGr)");
    CHECK(VkKeyScanExW(0xe0, HKL_US) == -1, "no a grave on the US layout");
    CHECK(MapVirtualKeyExW(VK_OEM_1, MAPVK_VK_TO_VSC, HKL_IT) == 0x1a, "the scan code of e grave");
    CHECK(MapVirtualKeyW(0x1e, MAPVK_VSC_TO_VK) == 'A', "scan code 0x1e is A");
    CHECK(MapVirtualKeyW('A', MAPVK_VK_TO_CHAR) == 'A', "MAPVK_VK_TO_CHAR");
    CHECK(LoadKeyboardLayoutW(L"00000410", 0) == HKL_IT, "LoadKeyboardLayout");
    HKL list[4];
    CHECK(GetKeyboardLayoutList(4, list) == 2 && list[0] == GetKeyboardLayout(0), "two layouts, the current one first");
    WCHAR name[KL_NAMELENGTH];
    CHECK(GetKeyboardLayoutNameW(name) && wcsncmp(name, L"0000040", 7) == 0, "GetKeyboardLayoutName");
    printf("ime.exe: layouts: e grave is VK_OEM_1 on the Italian layout, a grave VK_OEM_7, @ AltGr with VK_OEM_3\n");
}

static void send_unicode(WCHAR c)
{
    INPUT in[2];
    memset(in, 0, sizeof in);
    in[0].type = in[1].type = INPUT_KEYBOARD;
    in[0].ki.wScan = in[1].ki.wScan = c;
    in[0].ki.dwFlags = KEYEVENTF_UNICODE;
    in[1].ki.dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;
    CHECK(SendInput(2, in, sizeof(INPUT)) == 2, "SendInput");
}

static void input_checks(HWND w)
{
    nchars = 0;
    send_unicode(0xe8);
    send_unicode(0xe0);
    pump();
    CHECK(nchars == 2 && chars[0] == 0xe8 && chars[1] == 0xe0, "SendInput with KEYEVENTF_UNICODE gives WM_CHAR");

    nchars = 0;
    keybd_event('A', 0, 0, 0);
    keybd_event('A', 0, KEYEVENTF_KEYUP, 0);
    pump();
    CHECK(nchars == 1 && chars[0] == 'a', "keybd_event types a");
    CHECK(keydown_char == 'a', "ToUnicode in WM_KEYDOWN");
    BYTE keys[256];
    memset(keys, 0, sizeof keys);
    keys[VK_F7] = 0x81;
    CHECK(SetKeyboardState(keys) && (GetKeyState(VK_F7) & 0x8000), "SetKeyboardState and GetKeyState");
    keys[VK_F7] = 0;
    SetKeyboardState(keys);
    (void)w;
    printf("ime.exe: keys: SendInput and keybd_event reach WM_CHAR through TranslateMessage\n");
}

static void imm_checks(HWND w)
{
    CHECK(setcontext >= 1, "WM_IME_SETCONTEXT with the focus");
    HIMC c = ImmGetContext(w);
    CHECK(c != NULL, "ImmGetContext");
    CHECK(!ImmIsIME(GetKeyboardLayout(0)), "no layout is an IME");
    CHECK(ImmSetOpenStatus(c, TRUE) && ImmGetOpenStatus(c), "open status");
    DWORD conv = 7, sent = 7;
    CHECK(ImmSetConversionStatus(c, IME_CMODE_NATIVE, IME_SMODE_NONE) && ImmGetConversionStatus(c, &conv, &sent) &&
              conv == IME_CMODE_NATIVE && sent == IME_SMODE_NONE,
          "conversion status");
    COMPOSITIONFORM cf = {CFS_POINT, {10, 20}, {0, 0, 0, 0}}, cf2;
    memset(&cf2, 0, sizeof cf2);
    CHECK(ImmSetCompositionWindow(c, &cf) && ImmGetCompositionWindow(c, &cf2) && cf2.ptCurrentPos.y == 20,
          "the composition window");
    CANDIDATEFORM cand = {0, CFS_CANDIDATEPOS, {30, 40}, {0, 0, 0, 0}}, cand2;
    memset(&cand2, 0, sizeof cand2);
    CHECK(ImmSetCandidateWindow(c, &cand) && ImmGetCandidateWindow(c, 0, &cand2) && cand2.ptCurrentPos.x == 30,
          "the candidate window");

    nchars = 0;
    CHECK(ImmSetCompositionStringW(c, SCS_SETSTR, L"\x00e8\x00e0", 4, NULL, 0), "ImmSetCompositionString");
    WCHAR comp[8] = {0};
    CHECK(ImmGetCompositionStringW(c, GCS_COMPSTR, comp, sizeof comp) == 4 && comp[0] == 0xe8, "the composition");
    CHECK(started == 1 && comp_updates == 1, "WM_IME_STARTCOMPOSITION and WM_IME_COMPOSITION");
    CHECK(ImmNotifyIME(c, NI_COMPOSITIONSTR, CPS_COMPLETE, 0), "ImmNotifyIME");
    pump();
    CHECK(wcscmp(result, L"\x00e8\x00e0") == 0, "the result string");
    CHECK(nime == 2 && ime_chars[0] == 0xe8 && ime_chars[1] == 0xe0, "WM_IME_CHAR from DefWindowProc");
    CHECK(nchars == 2 && chars[0] == 0xe8 && chars[1] == 0xe0, "WM_CHAR from WM_IME_CHAR");
    CHECK(ended == 1, "WM_IME_ENDCOMPOSITION");
    ImmReleaseContext(w, c);

    HIMC old = ImmAssociateContext(w, NULL);
    CHECK(old == c && ImmGetContext(w) == NULL, "IME disabled for the window");
    ImmAssociateContext(w, old);
    HIMC mine = ImmCreateContext();
    CHECK(mine != NULL && mine != c && ImmDestroyContext(mine), "a context of the program's own");

    /* No Text Services Framework: programs fall back to IMM32. */
    static const CLSID clsid_threadmgr = {0x529a9e6b, 0x6587, 0x4f23, {0xab, 0x9e, 0x9c, 0x7d, 0x68, 0x3e, 0x3c, 0x50}};
    static const IID iid_unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    void *tsf = NULL;
    CoInitialize(NULL);
    CHECK(FAILED(CoCreateInstance(&clsid_threadmgr, NULL, CLSCTX_INPROC_SERVER, &iid_unknown, &tsf)) && !tsf,
          "no TSF thread manager");
    CoUninitialize();
    printf("ime.exe: IMM32: a composition of 2 characters gives WM_IME_CHAR and WM_CHAR\n");
}

int main(void)
{
    WNDCLASSW wc;
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = proc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ImeTest";
    RegisterClassW(&wc);
    HWND w = CreateWindowExW(0, L"ImeTest", L"IME", WS_OVERLAPPEDWINDOW, 0, 0, 200, 100, NULL, NULL, wc.hInstance,
                             NULL);
    if (!w)
        return 1;
    SetFocus(w);
    pump();
    layout_checks();
    input_checks(w);
    imm_checks(w);
    DestroyWindow(w);
    if (failures) {
        printf("ime.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("ime.exe: All text input checks passed\n");
    return 81;
}
