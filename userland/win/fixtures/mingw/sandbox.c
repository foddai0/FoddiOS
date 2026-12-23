/* Tokens, integrity levels, window stations and desktops (ADR-0131): a
 * broker reads its own token, makes a restricted low-integrity token the
 * way sandboxes do, makes a desktop of its own and starts a copy of
 * itself with both (CreateProcessAsUser). The child finds its token and
 * desktop, cannot write outside AppData\LocalLow and impersonates.
 *
 * Exit code 85 when every check passes (the child's own code is 52).
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <sddl.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int failures;

#define CHECK(cond, what)                                 \
    do {                                                  \
        if (!(cond)) {                                    \
            printf("sandbox.exe: FAILED: %s\n", what);    \
            failures++;                                   \
        }                                                 \
    } while (0)

#define DESKTOP_NAME L"foddi_sandbox_test_desktop"

static BYTE info[1024];

/* The token's information of `cls` in `info`. */
static BOOL query(HANDLE token, TOKEN_INFORMATION_CLASS cls)
{
    DWORD len = 0;
    return GetTokenInformation(token, cls, info, sizeof info, &len);
}

static DWORD integrity(HANDLE token)
{
    if (!query(token, TokenIntegrityLevel))
        return 0xffffffff;
    PSID label = ((TOKEN_MANDATORY_LABEL *)info)->Label.Sid;
    return *GetSidSubAuthority(label, *GetSidSubAuthorityCount(label) - 1);
}

static BOOL member(HANDLE token, WELL_KNOWN_SID_TYPE kind)
{
    BYTE sid[SECURITY_MAX_SID_SIZE];
    DWORD size = sizeof sid;
    BOOL is = FALSE;
    CreateWellKnownSid(kind, NULL, sid, &size);
    return CheckTokenMembership(token, sid, &is) && is;
}

static BOOL object_name(HANDLE h, WCHAR *out, DWORD room)
{
    DWORD needed = 0;
    return GetUserObjectInformationW(h, UOI_NAME, out, room, &needed);
}

static int child(void)
{
    int bad = 0;
#define CHILD_CHECK(cond, what)                                   \
    do {                                                          \
        if (!(cond)) {                                            \
            printf("sandbox.exe: FAILED: child: %s\n", what);     \
            bad++;                                                \
        }                                                         \
    } while (0)
    HANDLE token = NULL;
    CHILD_CHECK(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token), "OpenProcessToken");
    CHILD_CHECK(IsTokenRestricted(token), "its token is restricted");
    CHILD_CHECK(integrity(token) == SECURITY_MANDATORY_LOW_RID, "it runs at low integrity");
    CHILD_CHECK(query(token, TokenPrivileges) && ((TOKEN_PRIVILEGES *)info)->PrivilegeCount == 1,
                "only one privilege is left");
    WCHAR name[64] = { 0 };
    CHILD_CHECK(object_name(GetThreadDesktop(GetCurrentThreadId()), name, sizeof name)
                    && wcscmp(name, DESKTOP_NAME) == 0,
                "it is on the broker's desktop");

    /* No write up: C:\ is out of reach, AppData\LocalLow is not. */
    HANDLE f = CreateFileW(L"C:\\sandbox-escape.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHILD_CHECK(f == INVALID_HANDLE_VALUE && GetLastError() == ERROR_ACCESS_DENIED, "C:\\ cannot be written");
    if (f != INVALID_HANDLE_VALUE) {
        CloseHandle(f);
        DeleteFileW(L"C:\\sandbox-escape.txt");
    }
    WCHAR low[MAX_PATH], file[MAX_PATH];
    GetEnvironmentVariableW(L"USERPROFILE", low, MAX_PATH);
    wcscat(low, L"\\AppData\\LocalLow");
    CreateDirectoryW(low, NULL);
    swprintf(file, MAX_PATH, L"%ls\\sandbox-test.txt", low);
    f = CreateFileW(file, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    if (f == INVALID_HANDLE_VALUE)
        printf("sandbox.exe: child: writing %ls gave error %lu\n", file, GetLastError());
    CHILD_CHECK(f != INVALID_HANDLE_VALUE, "AppData\\LocalLow can be written");
    if (f != INVALID_HANDLE_VALUE) {
        CloseHandle(f);
        CHILD_CHECK(DeleteFileW(file), "and the file deleted");
    }

    /* Impersonation. */
    HANDLE thread_token = NULL;
    CHILD_CHECK(!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &thread_token)
                    && GetLastError() == ERROR_NO_TOKEN,
                "no thread token at first");
    CHILD_CHECK(ImpersonateSelf(SecurityImpersonation), "ImpersonateSelf");
    CHILD_CHECK(OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &thread_token), "OpenThreadToken");
    CHILD_CHECK(query(thread_token, TokenType) && *(TOKEN_TYPE *)info == TokenImpersonation,
                "an impersonation token");
    CHILD_CHECK(member(NULL, WinWorldSid) && !member(NULL, WinBuiltinUsersSid),
                "Everyone counts, Users is for deny only");
    CloseHandle(thread_token);
    CHILD_CHECK(RevertToSelf(), "RevertToSelf");
    CHILD_CHECK(!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &thread_token), "reverted");
    CloseHandle(token);
    return bad ? 1 : 52;
}

int main(int argc, char **argv)
{
    if (argc == 2 && strcmp(argv[1], "child") == 0)
        return child();

    /* The broker's own token. */
    HANDLE token = NULL;
    CHECK(OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &token), "OpenProcessToken");
    DWORD needed = 0;
    CHECK(!GetTokenInformation(token, TokenUser, NULL, 0, &needed) && GetLastError() == ERROR_INSUFFICIENT_BUFFER
              && needed > sizeof(TOKEN_USER),
          "the size of TokenUser");
    LPWSTR text = NULL;
    CHECK(query(token, TokenUser) && ConvertSidToStringSidW(((TOKEN_USER *)info)->User.Sid, &text)
              && wcsncmp(text, L"S-1-5-21-", 9) == 0,
          "the user's SID");
    LocalFree(text);
    WCHAR account[64], domain[64], user[64];
    DWORD an = 64, dn = 64, un = 64;
    SID_NAME_USE use;
    GetUserNameW(user, &un);
    CHECK(LookupAccountSidW(NULL, ((TOKEN_USER *)info)->User.Sid, account, &an, domain, &dn, &use)
              && wcscmp(account, user) == 0 && use == SidTypeUser,
          "LookupAccountSid names the user");
    CHECK(integrity(token) == SECURITY_MANDATORY_MEDIUM_RID, "medium integrity");
    CHECK(query(token, TokenType) && *(TOKEN_TYPE *)info == TokenPrimary, "a primary token");
    LUID notify;
    CHECK(LookupPrivilegeValueW(NULL, L"SeChangeNotifyPrivilege", &notify), "LookupPrivilegeValue");
    BOOL has_notify = FALSE;
    if (query(token, TokenPrivileges)) {
        TOKEN_PRIVILEGES *p = (TOKEN_PRIVILEGES *)info;
        for (DWORD i = 0; i < p->PrivilegeCount; i++)
            if (p->Privileges[i].Luid.LowPart == notify.LowPart && (p->Privileges[i].Attributes & SE_PRIVILEGE_ENABLED))
                has_notify = TRUE;
    }
    CHECK(has_notify, "SeChangeNotifyPrivilege is enabled");
    CHECK(member(NULL, WinBuiltinUsersSid) && !member(NULL, WinBuiltinAdministratorsSid), "in Users, not Administrators");
    CHECK(!IsTokenRestricted(token), "not restricted");

    /* SIDs. */
    PSID low_label = NULL, admins = NULL;
    CHECK(ConvertStringSidToSidW(L"S-1-16-4096", &low_label) && IsWellKnownSid(low_label, WinLowLabelSid),
          "the low label SID");
    SID_IDENTIFIER_AUTHORITY nt = SECURITY_NT_AUTHORITY;
    BYTE known[SECURITY_MAX_SID_SIZE];
    DWORD size = sizeof known;
    CHECK(AllocateAndInitializeSid(&nt, 2, SECURITY_BUILTIN_DOMAIN_RID, DOMAIN_ALIAS_RID_ADMINS, 0, 0, 0, 0, 0, 0,
                                   &admins)
              && CreateWellKnownSid(WinBuiltinAdministratorsSid, NULL, known, &size) && EqualSid(admins, known),
          "AllocateAndInitializeSid and CreateWellKnownSid agree");
    FreeSid(admins);
    printf("sandbox.exe: the broker's token and SIDs read as Windows gives them\n");

    /* A restricted token, as sandboxes make one. */
    BYTE everyone[SECURITY_MAX_SID_SIZE], restricted_code[SECURITY_MAX_SID_SIZE], users[SECURITY_MAX_SID_SIZE];
    DWORD s1 = sizeof everyone, s2 = sizeof restricted_code, s3 = sizeof users;
    CreateWellKnownSid(WinWorldSid, NULL, everyone, &s1);
    CreateWellKnownSid(WinRestrictedCodeSid, NULL, restricted_code, &s2);
    CreateWellKnownSid(WinBuiltinUsersSid, NULL, users, &s3);
    query(token, TokenUser);
    BYTE user_sid[SECURITY_MAX_SID_SIZE];
    CopySid(sizeof user_sid, user_sid, ((TOKEN_USER *)info)->User.Sid);
    SID_AND_ATTRIBUTES disable[2] = { { user_sid, 0 }, { users, 0 } };
    SID_AND_ATTRIBUTES restrict_to[2] = { { everyone, 0 }, { restricted_code, 0 } };
    HANDLE restricted = NULL;
    CHECK(CreateRestrictedToken(token, DISABLE_MAX_PRIVILEGE, 2, disable, 0, NULL, 2, restrict_to, &restricted),
          "CreateRestrictedToken");
    TOKEN_MANDATORY_LABEL label = { { low_label, SE_GROUP_INTEGRITY } };
    CHECK(SetTokenInformation(restricted, TokenIntegrityLevel, &label, sizeof label + GetLengthSid(low_label)),
          "lowering the integrity");
    CHECK(IsTokenRestricted(restricted) && integrity(restricted) == SECURITY_MANDATORY_LOW_RID, "a restricted low token");
    PSID medium = NULL;
    ConvertStringSidToSidW(L"S-1-16-8192", &medium);
    TOKEN_MANDATORY_LABEL up = { { medium, SE_GROUP_INTEGRITY } };
    CHECK(!SetTokenInformation(restricted, TokenIntegrityLevel, &up, sizeof up + GetLengthSid(medium))
              && GetLastError() == ERROR_PRIVILEGE_NOT_HELD,
          "the integrity cannot go back up");
    LocalFree(medium);
    HANDLE imp = NULL;
    CHECK(DuplicateToken(restricted, SecurityImpersonation, &imp) && member(imp, WinWorldSid)
              && !member(imp, WinBuiltinUsersSid),
          "membership in the restricted token");
    CloseHandle(imp);
    printf("sandbox.exe: a restricted low-integrity token was made\n");

    /* Window stations and desktops. */
    WCHAR name[64];
    HWINSTA station = GetProcessWindowStation();
    USEROBJECTFLAGS flags;
    CHECK(object_name(station, name, sizeof name) && wcscmp(name, L"WinSta0") == 0, "the window station");
    CHECK(GetUserObjectInformationW(station, UOI_FLAGS, &flags, sizeof flags, &needed) && (flags.dwFlags & WSF_VISIBLE),
          "WinSta0 is visible");
    CHECK(object_name(GetThreadDesktop(GetCurrentThreadId()), name, sizeof name) && wcscmp(name, L"Default") == 0,
          "the thread's desktop");
    HDESK desk = CreateDesktopW(DESKTOP_NAME, NULL, NULL, 0, GENERIC_ALL, NULL);
    CHECK(desk && object_name(desk, name, sizeof name) && wcscmp(name, DESKTOP_NAME) == 0, "CreateDesktop");
    CHECK(GetUserObjectInformationW(desk, UOI_TYPE, name, sizeof name, &needed) && wcscmp(name, L"Desktop") == 0,
          "its type");
    printf("sandbox.exe: the window station and a new desktop answer\n");

    /* A Windows profile always has AppData\LocalLow; the test disk may not
     * have the profile's folders yet (before the first-boot setup there is
     * no account), so the broker (at medium integrity) makes the ones that
     * are missing for its child and removes them again afterwards: a test
     * must not leave a profile folder on the disk. */
    WCHAR created[4][MAX_PATH];
    int created_count = 0;
    WCHAR folder[MAX_PATH];
    GetEnvironmentVariableW(L"USERPROFILE", folder, MAX_PATH);
    const WCHAR *parts[] = {NULL, L"\\AppData", L"\\LocalLow"};
    WCHAR step[MAX_PATH] = L"C:\\Users";
    if (CreateDirectoryW(step, NULL))
        wcscpy(created[created_count++], step);
    for (int i = 0; i < 3; i++) {
        if (i == 0)
            wcscpy(step, folder);
        else
            wcscat(step, parts[i]);
        if (CreateDirectoryW(step, NULL))
            wcscpy(created[created_count++], step);
        else if (GetLastError() != ERROR_ALREADY_EXISTS)
            CHECK(FALSE, "the profile's folders");
    }

    /* The child, with both. */
    STARTUPINFOW si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.lpDesktop = L"WinSta0\\" DESKTOP_NAME;
    WCHAR self[MAX_PATH], line[MAX_PATH + 16];
    GetModuleFileNameW(NULL, self, MAX_PATH);
    swprintf(line, MAX_PATH + 16, L"\"%ls\" child", self);
    PROCESS_INFORMATION pi;
    BOOL made = CreateProcessAsUserW(restricted, NULL, line, NULL, NULL, FALSE, CREATE_SUSPENDED, NULL, NULL, &si, &pi);
    CHECK(made, "CreateProcessAsUser");
    if (made) {
        ResumeThread(pi.hThread);
        WaitForSingleObject(pi.hProcess, 20000);
        DWORD code = 0;
        GetExitCodeProcess(pi.hProcess, &code);
        CHECK(code == 52, "the child found its token and desktop (exit code 52)");
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
        printf("sandbox.exe: the restricted child ran on the new desktop\n");
    }
    /* C:\Users may have got the account's folder meanwhile: then it stays. */
    while (created_count > 0)
        CHECK(RemoveDirectoryW(created[--created_count]) || GetLastError() == ERROR_DIR_NOT_EMPTY,
              "removing the profile folders it made");
    CloseDesktop(desk);
    CloseHandle(restricted);
    CloseHandle(token);
    LocalFree(low_label);
    if (failures) {
        printf("sandbox.exe: %d checks failed\n", failures);
        return 1;
    }
    printf("sandbox.exe: All token and desktop checks passed\n");
    return 85;
}
