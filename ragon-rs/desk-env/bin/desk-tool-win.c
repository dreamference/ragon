/* Compile as a Unicode console executable and copy it to each desk alias. */
#define UNICODE
#define _UNICODE
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <wchar.h>

int wmain(void)
{
    wchar_t image[32768], runtime[32768], command[32768];
    DWORD length = GetModuleFileNameW(NULL, image, ARRAYSIZE(image));
    if (length == 0 || length >= ARRAYSIZE(image))
        return 127;
    wchar_t *slash = wcsrchr(image, L'\\');
    if (!slash)
        return 127;
    wchar_t *alias = slash + 1;
    *slash = L'\0';
    wchar_t *extension = wcsrchr(alias, L'.');
    if (extension)
        *extension = L'\0';

    /* The original argument tail is already quoted for the Windows argv parser. */
    const wchar_t *tail = GetCommandLineW();
    if (*tail == L'"') {
        ++tail;
        while (*tail && *tail != L'"')
            ++tail;
        if (*tail)
            ++tail;
    } else {
        while (*tail && *tail != L' ' && *tail != L'\t')
            ++tail;
    }

    if (swprintf(runtime, ARRAYSIZE(runtime), L"%ls\\..\\python\\python.exe", image) < 0 ||
        swprintf(command, ARRAYSIZE(command), L"\"%ls\" -I -S -B \"%ls\\desk_tool.py\" \"%ls\"%ls",
                 runtime, image, alias, tail) < 0)
        return 127;
    STARTUPINFOW startup = {0};
    PROCESS_INFORMATION process;
    startup.cb = sizeof(startup);
    startup.dwFlags = STARTF_USESTDHANDLES;
    startup.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    startup.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
    startup.hStdError = GetStdHandle(STD_ERROR_HANDLE);
    if (!CreateProcessW(runtime, command, NULL, NULL, TRUE, 0, NULL, NULL, &startup, &process)) {
        fwprintf(stderr, L"Could not start desk Python (Win32 error %lu).\n", GetLastError());
        return 127;
    }
    CloseHandle(process.hThread);
    DWORD code = 1;
    if (WaitForSingleObject(process.hProcess, INFINITE) == WAIT_OBJECT_0)
        GetExitCodeProcess(process.hProcess, &code);
    CloseHandle(process.hProcess);
    return (int)code;
}
