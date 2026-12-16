// N-5 on Windows (vscode.py, gdb_handles_of_the_host): stands in for atc as VS Code runs it. For
// `debugger adapter-host`, it first writes what its standard handles are, as VS Code gave them, to
// ATC_WF_PROBE_LOG. Then, for every command, it runs the atc of ATC_WF_PROBE_ATC with the same
// arguments and the same handles, and ends with its exit code.
#include <windows.h>
#include <winternl.h>
#include <cstdio>
#include <string>

typedef BOOL(WINAPI* Compare)(HANDLE, HANDLE);

static std::wstring variable(const wchar_t* name) {
    wchar_t value[2048];
    DWORD length = GetEnvironmentVariableW(name, value, 2048);
    return length && length < 2048 ? std::wstring(value, length) : std::wstring();
}

static void describe(FILE* log, const char* name, HANDLE handle) {
    DWORD type = GetFileType(handle);
    fprintf(log, "\"%s\": {\"type\": \"%s\"", name,
            type == FILE_TYPE_PIPE ? "pipe" : type == FILE_TYPE_CHAR ? "char" : type == FILE_TYPE_DISK ? "file" : "unknown");
    if (type == FILE_TYPE_PIPE) {
        DWORD flags = 0;
        if (GetNamedPipeInfo(handle, &flags, nullptr, nullptr, nullptr)) {
            fprintf(log, ", \"end\": \"%s\"", flags & PIPE_SERVER_END ? "server" : "client");
        }
        alignas(8) char buffer[1024] = {};
        if (GetFileInformationByHandleEx(handle, FileNameInfo, buffer, sizeof buffer - 2)) {
            auto* info = reinterpret_cast<FILE_NAME_INFO*>(buffer);
            char narrow[512] = {};
            WideCharToMultiByte(CP_UTF8, 0, info->FileName, info->FileNameLength / 2, narrow, sizeof narrow - 1, nullptr,
                                nullptr);
            std::string escaped;
            for (const char* at = narrow; *at; ++at) escaped += *at == '\\' ? std::string("\\\\") : std::string(1, *at);
            fprintf(log, ", \"name\": \"%s\"", escaped.c_str());
        }
    }
    typedef NTSTATUS(NTAPI * Query)(HANDLE, PIO_STATUS_BLOCK, PVOID, ULONG, ULONG);
    auto query = reinterpret_cast<Query>(GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtQueryInformationFile"));
    IO_STATUS_BLOCK status{};
    ULONG mode = 0;
    if (query && query(handle, &status, &mode, sizeof mode, 16) == 0) {  // FileModeInformation
        fprintf(log, ", \"io\": \"%s\"", mode & 0x30 ? "synchronous" : "overlapped");
    }
    fprintf(log, "}");
}

int wmain() {
    std::wstring line = GetCommandLineW();
    // The arguments after the name of this program, as they were given.
    size_t rest = 0;
    if (!line.empty() && line[0] == L'"') {
        rest = line.find(L'"', 1);
        rest = rest == std::wstring::npos ? line.size() : rest + 1;
    } else {
        rest = line.find(L' ');
        rest = rest == std::wstring::npos ? line.size() : rest;
    }
    std::wstring arguments = line.substr(rest);
    HANDLE in = GetStdHandle(STD_INPUT_HANDLE), out = GetStdHandle(STD_OUTPUT_HANDLE),
           err = GetStdHandle(STD_ERROR_HANDLE);
    std::wstring path = variable(L"ATC_WF_PROBE_LOG");
    if (arguments.find(L"adapter-host") != std::wstring::npos && !path.empty()) {
        FILE* log = _wfopen(path.c_str(), L"a");
        if (log) {
            auto same = reinterpret_cast<Compare>(GetProcAddress(GetModuleHandleW(L"kernelbase.dll"), "CompareObjectHandles"));
            fprintf(log, "{");
            describe(log, "stdin", in);
            fprintf(log, ", ");
            describe(log, "stdout", out);
            fprintf(log, ", ");
            describe(log, "stderr", err);
            if (same) {
                fprintf(log, ", \"stdin=stdout\": %s, \"stdout=stderr\": %s", same(in, out) ? "true" : "false",
                        same(out, err) ? "true" : "false");
            }
            fprintf(log, "}\n");
            fclose(log);
        }
    }
    std::wstring atc = variable(L"ATC_WF_PROBE_ATC");
    std::wstring command = L"\"" + atc + L"\"" + arguments;
    STARTUPINFOW startup{};
    startup.cb = sizeof startup;
    startup.dwFlags = STARTF_USESTDHANDLES;
    startup.hStdInput = in;
    startup.hStdOutput = out;
    startup.hStdError = err;
    PROCESS_INFORMATION started{};
    if (atc.empty() || !CreateProcessW(atc.c_str(), command.data(), nullptr, nullptr, TRUE, 0, nullptr, nullptr, &startup,
                                       &started)) {
        return 70;
    }
    CloseHandle(started.hThread);
    WaitForSingleObject(started.hProcess, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(started.hProcess, &code);
    return static_cast<int>(code);
}
