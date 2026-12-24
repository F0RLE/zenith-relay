// Developer-only Windows SDK probe. Never register this CLSID for production.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <objbase.h>
#include <appmodel.h>
#include <wrl.h>
#include <pluginauthenticator.h>
#include <webauthn.h>
#include <webauthnplugin.h>
#include <cstdio>
#include <string_view>
#include <array>

constexpr CLSID probeId = {0x4233107b, 0xe649, 0x4037, {0x8e,0xc2,0x95,0x7d,0x8e,0x79,0xe9,0x3f}};
constexpr auto testRp = L"relay-passkey.test";
// Keep the plugin's own RP outside the test site's domain. Only testRp is
// advertised for credential operations, and the COM handler enforces it too.
constexpr auto pluginRp = L"relay-provider.test";
constexpr auto probeName = L"Zenith Relay (local test)";
// CTAP authenticatorGetInfo: FIDO 2.0/2.1, dedicated test AAGUID, resident
// credentials with user presence and verification, internal transport, ES256.
constexpr BYTE aaguid[] = {0xe9,0x7c,0x91,0xe3,0x37,0x9c,0x4c,0x06,0xb6,0x10,0xfd,0xac,0x17,0x0c,0xc4,0x0f};
constexpr auto info = [] {
    auto value = std::to_array<BYTE>({
    0xa5, 1, 0x82, 0x68,'F','I','D','O','_','2','_','0', 0x68,'F','I','D','O','_','2','_','1',
    3, 0x50, 0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
    4, 0xa3, 0x62,'r','k',0xf5, 0x62,'u','p',0xf5, 0x62,'u','v',0xf5,
    9, 0x81,0x68,'i','n','t','e','r','n','a','l',
    10, 0x81,0xa2,0x63,'a','l','g',0x26,0x64,'t','y','p','e',0x6a,
    'p','u','b','l','i','c','-','k','e','y'
    });
    for (size_t i = 0; i < sizeof(aaguid); ++i) value[23+i] = aaguid[i];
    return value;
}();

template<class F> F resolve(HMODULE dll, const char* name) {
    auto fn = GetProcAddress(dll, name);
    if (!fn) std::printf("unavailable=%s\n", name);
    return reinterpret_cast<F>(fn);
}

#include "authenticator.h"
#include "native-client.h"

static int run(std::wstring_view mode) {
    auto dll = LoadLibraryExW(L"webauthn.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!dll) return 1;
#define API(name) const auto name##Fn = resolve<decltype(&name)>(dll, #name)
    API(WebAuthNPluginGetAuthenticatorState);
    API(WebAuthNPluginAddAuthenticator);
    API(WebAuthNPluginFreeAddAuthenticatorResponse);
    API(WebAuthNPluginRemoveAuthenticator);
    API(WebAuthNGetApiVersionNumber);
    API(WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable);
    if (!WebAuthNPluginGetAuthenticatorStateFn || !WebAuthNPluginAddAuthenticatorFn ||
        !WebAuthNPluginFreeAddAuthenticatorResponseFn || !WebAuthNPluginRemoveAuthenticatorFn ||
        !WebAuthNGetApiVersionNumberFn || !WebAuthNIsUserVerifyingPlatformAuthenticatorAvailableFn)
        return 1;
    BOOL uv = FALSE;
    if (mode == L"test") return testCredential(dll);
    if (mode == L"policy") return testPolicy();
    if (mode == L"native-test") return testNativeVerifier();
    if (mode == L"native-list") return checkNativeList(dll);
    auto hr = WebAuthNIsUserVerifyingPlatformAuthenticatorAvailableFn(&uv);
    std::printf("api=%lu platform_uv=%d hr=%08lx\n", WebAuthNGetApiVersionNumberFn(), uv, hr);
    AUTHENTICATOR_STATE state{};
    hr = WebAuthNPluginGetAuthenticatorStateFn(probeId, &state);
    if (mode == L"native" || mode == L"picker") {
        if (FAILED(hr) || state != AuthenticatorState_Enabled || !uv ||
            WebAuthNGetApiVersionNumberFn() < 9) {
            std::puts("Native test requires the enabled test provider, Windows Hello and API 9.");
            return 8;
        }
        return nativeClient(dll, mode == L"picker");
    }
    std::printf("probe_before=%08lx\n", hr);
    if (mode == L"status") return hr == NTE_NOT_FOUND ? 0 : 2;
    if (mode == L"server") return serveProbe(dll);
    if (hr != NTE_NOT_FOUND) {
        std::puts("Probe CLSID is in use or its status is unknown.");
        return 2;
    }
    LPCWSTR domains[] = {testRp};
    WEBAUTHN_PLUGIN_ADD_AUTHENTICATOR_OPTIONS options{
        probeName, probeId, pluginRp, nullptr, nullptr,
        static_cast<DWORD>(info.size()), info.data(), 1, domains
    };
    PWEBAUTHN_PLUGIN_ADD_AUTHENTICATOR_RESPONSE result{};
    hr = WebAuthNPluginAddAuthenticatorFn(&options, &result);
    const bool hasKey = result && result->cbOpSignPubKey && result->pbOpSignPubKey;
    if (hasKey && result->cbOpSignPubKey >= sizeof(BCRYPT_KEY_BLOB)) {
        const auto key = reinterpret_cast<BCRYPT_KEY_BLOB*>(result->pbOpSignPubKey);
        std::printf("operation_key_format=%08lx size=%lu\n", key->Magic, result->cbOpSignPubKey);
    }
    if (result) WebAuthNPluginFreeAddAuthenticatorResponseFn(result);
    std::printf("probe_add=%08lx operation_key=%d\n", hr, hasKey);
    if (hr == HRESULT_FROM_WIN32(APPMODEL_ERROR_NO_PACKAGE)) {
        std::puts("Provider registration needs package identity.");
        return 3;
    }
    if (FAILED(hr)) return 6;
    hr = WebAuthNPluginGetAuthenticatorStateFn(probeId, &state);
    std::printf("probe_registered=%08lx enabled=%d\n", hr, state);
    if (SUCCEEDED(hr)) {
        Microsoft::WRL::ComPtr<IPluginAuthenticator> plugin;
        hr = CoCreateInstance(probeId, nullptr, CLSCTX_LOCAL_SERVER, IID_PPV_ARGS(&plugin));
        PLUGIN_LOCK_STATUS lock{};
        if (SUCCEEDED(hr)) hr = plugin->GetLockStatus(&lock);
        std::printf("com_lock=%08lx locked=%d\n", hr, lock == PluginLocked);
        if (SUCCEEDED(hr) && lock != PluginLocked) hr = E_UNEXPECTED;
        if (SUCCEEDED(hr)) {
            WEBAUTHN_PLUGIN_OPERATION_REQUEST invalid{};
            // MIDL requires non-null buffers, even for an invalid request.
            BYTE unused{};
            invalid.pbRequestSignature = invalid.pbEncodedRequest = &unused;
            invalid.cbRequestSignature = invalid.cbEncodedRequest = 1;
            invalid.requestType = WEBAUTHN_PLUGIN_REQUEST_TYPE_CTAP2_CBOR;
            WEBAUTHN_PLUGIN_OPERATION_RESPONSE response{};
            const auto make = plugin->MakeCredential(&invalid, &response);
            const auto get = plugin->GetAssertion(&invalid, &response);
            std::printf("invalid_make=%08lx invalid_get=%08lx\n", make, get);
            if (make != E_INVALIDARG || get != E_INVALIDARG) hr = E_UNEXPECTED;
            invalid.transactionId = probeId;
            BYTE badSignature[96]{};
            invalid.pbRequestSignature = badSignature;
            invalid.cbRequestSignature = sizeof(badSignature);
            const auto bad = plugin->GetAssertion(&invalid, &response);
            std::printf("bad_signature=%08lx\n", bad);
            if (bad != NTE_BAD_SIGNATURE || response.pbEncodedResponse || response.cbEncodedResponse) hr = E_UNEXPECTED;
        }
        if (mode == L"interactive" && SUCCEEDED(hr) && uv) {
            std::puts("waiting");
            std::fflush(stdout);
            bool ready = false;
            for (int i = 0; i < 760 && GetFileAttributesW(L"stop") == INVALID_FILE_ATTRIBUTES; ++i) {
                if (!ready && SUCCEEDED(WebAuthNPluginGetAuthenticatorStateFn(probeId, &state)) &&
                    state == AuthenticatorState_Enabled) {
                    std::puts("ready");
                    std::fflush(stdout);
                    ready = true;
                }
                Sleep(500);
            }
            if (!ready) hr = E_ABORT;
        } else if (mode == L"interactive") hr = E_ABORT;
    }
    const auto removed = WebAuthNPluginRemoveAuthenticatorFn(probeId);
    const auto after = WebAuthNPluginGetAuthenticatorStateFn(probeId, &state);
    std::printf("probe_remove=%08lx probe_after=%08lx\n", removed, after);
    if (FAILED(removed) || after != NTE_NOT_FOUND) return 4;
    return SUCCEEDED(hr) && hasKey ? 0 : 5;
}

static int probe(int argc, wchar_t** argv) {
    if (argc < 2) return 64;
    std::wstring_view arg(argv[1]);
    if (arg != L"status" && arg != L"roundtrip" && arg != L"interactive" && arg != L"policy" &&
        arg != L"server" && arg != L"test" && arg != L"native" && arg != L"native-test" &&
        arg != L"native-list" && arg != L"picker") return 64;
    if (FAILED(CoInitializeEx(nullptr, COINIT_MULTITHREADED))) return 1;
    const auto code = run(arg);
    CoUninitialize();
    return code;
}

#ifdef PACKAGED_PROBE
int WINAPI wWinMain(HINSTANCE, HINSTANCE, PWSTR, int) {
    // Only fixed, non-sensitive diagnostics are written to the package's own directory.
    wchar_t dir[MAX_PATH]{};
    auto length = GetModuleFileNameW(nullptr, dir, MAX_PATH);
    if (!length || length >= MAX_PATH) return 1;
    auto slash = wcsrchr(dir, L'\\');
    if (!slash) return 1;
    *slash = 0;
    if (!SetCurrentDirectoryW(dir)) return 1;
    if (__argc >= 2 && std::wstring_view(__wargv[1]) == L"server") return probe(__argc, __wargv);
    // The runner reads flushed readiness markers while this process is alive.
    // _wfreopen_s denies those concurrent reads.
#pragma warning(suppress: 4996)
    if (!_wfreopen(L"result.log", L"w", stdout)) return 1;
    int result = probe(__argc, __wargv);
    std::printf("exit=%d\n", result);
    return result;
}
#else
int wmain(int argc, wchar_t** argv) { return probe(argc, argv); }
#endif
