#pragma once
#include "credential.h"
#include <atomic>
#include <mutex>

namespace wrl = Microsoft::WRL;
static HMODULE webauthn{};
// Only fixed stages and HRESULTs; never serialize a WebAuthn request.
static void trace(const char* stage, HRESULT hr = S_OK) noexcept {
    FILE* log{};
    if (!_wfopen_s(&log, L"callbacks.log", L"a")) {
        std::fprintf(log, "callback=%s hr=%08lx\n", stage, hr);
        std::fclose(log);
    }
}
#define PLUGIN_API(name) \
    auto name##Fn = resolve<decltype(&name)>(webauthn, #name); \
    require(name##Fn != nullptr)

// Windows authenticates both the operation and Hello verification over the
// encoded request. Never accept just a successful HRESULT for user consent.
static void verify(const WEBAUTHN_PLUGIN_OPERATION_REQUEST& req, bool hello) {
    PLUGIN_API(WebAuthNPluginGetOperationSigningPublicKey);
    PLUGIN_API(WebAuthNPluginGetUserVerificationPublicKey);
    PLUGIN_API(WebAuthNPluginFreePublicKeyResponse);
    PLUGIN_API(WebAuthNPluginPerformUserVerification);
    PLUGIN_API(WebAuthNPluginFreeUserVerificationResponse);
    DWORD size{};
    BYTE* blob{};
    check(hello ? WebAuthNPluginGetUserVerificationPublicKeyFn(probeId, &size, &blob)
                : WebAuthNPluginGetOperationSigningPublicKeyFn(probeId, &size, &blob));
    std::unique_ptr<BYTE,decltype(WebAuthNPluginFreePublicKeyResponseFn)> pub(blob,WebAuthNPluginFreePublicKeyResponseFn);
    require(blob && size >= sizeof(BCRYPT_KEY_BLOB));
    const auto magic = reinterpret_cast<BCRYPT_KEY_BLOB*>(blob)->Magic;
    const bool rsa = magic == BCRYPT_RSAPUBLIC_MAGIC;
    BCRYPT_ALG_HANDLE algorithm{};
    switch (magic) {
        case BCRYPT_RSAPUBLIC_MAGIC: algorithm = BCRYPT_RSA_ALG_HANDLE; break;
        case BCRYPT_ECDSA_PUBLIC_P256_MAGIC: algorithm = BCRYPT_ECDSA_P256_ALG_HANDLE; break;
        case BCRYPT_ECDSA_PUBLIC_P384_MAGIC: algorithm = BCRYPT_ECDSA_P384_ALG_HANDLE; break;
        case BCRYPT_ECDSA_PUBLIC_P521_MAGIC: algorithm = BCRYPT_ECDSA_P521_ALG_HANDLE; break;
        default: throw HRESULT(NTE_NOT_SUPPORTED);
    }
    BCRYPT_KEY_HANDLE handle{};
    check(BCryptImportKeyPair(algorithm,
          nullptr, rsa ? BCRYPT_RSAPUBLIC_BLOB : BCRYPT_ECCPUBLIC_BLOB, &handle, blob, size, 0));
    Key key(handle, BCryptDestroyKey);
    auto hash = digest({req.pbEncodedRequest, req.cbEncodedRequest});
    auto sig = req.pbRequestSignature;
    DWORD n = req.cbRequestSignature;
    std::unique_ptr<BYTE,decltype(WebAuthNPluginFreeUserVerificationResponseFn)> proof(nullptr,WebAuthNPluginFreeUserVerificationResponseFn);
    if (hello) {
        trace("hello-prompt");
        WEBAUTHN_PLUGIN_USER_VERIFICATION_REQUEST uv{req.hWnd,req.transactionId,username,L"Zenith Relay: relay-passkey.test"};
        sig = nullptr;
        check(WebAuthNPluginPerformUserVerificationFn(&uv, &n, &sig));
        proof.reset(sig);
    }
    require(sig && n);
    BCRYPT_PSS_PADDING_INFO padding{BCRYPT_SHA256_ALGORITHM,32};
    if (BCryptVerifySignature(handle, rsa ? &padding : nullptr, hash.data(), 32, sig, n,
                              rsa ? BCRYPT_PAD_PSS : 0) < 0) throw HRESULT(NTE_BAD_SIGNATURE);
}

struct Session {
    std::mutex operation, state;
    GUID active{};
    std::atomic<bool> cancelled{};
    std::unique_ptr<Credential> saved;
    std::vector<GUID> seen;

    void validate(const WEBAUTHN_CTAPCBOR_MAKE_CREDENTIAL_REQUEST& r) {
        auto user = r.pUserInformation;
        require(!saved && user && equal(userId,user->cbId,user->pbId) &&
                user->pwszName && std::wstring_view(user->pwszName) == username);
        const auto& p = r.WebAuthNCredentialParameters;
        for (DWORD i=0; i<p.cCredentialParameters; ++i)
            if (p.pCredentialParameters[i].lAlg == WEBAUTHN_COSE_ALGORITHM_ECDSA_P256_WITH_SHA256) return;
        throw HRESULT(NTE_NOT_SUPPORTED);
    }
    void validate(const WEBAUTHN_CTAPCBOR_GET_ASSERTION_REQUEST& r) {
        require(saved && (!r.CredentialList.cCredentials || saved->matches(r.CredentialList)));
    }
    template<class T> void complete(const T& r, const WEBAUTHN_PLUGIN_OPERATION_REQUEST& req,
                                   WEBAUTHN_PLUGIN_OPERATION_RESPONSE& response) {
        constexpr bool make = std::is_same_v<T,WEBAUTHN_CTAPCBOR_MAKE_CREDENTIAL_REQUEST>;
        require(equal({reinterpret_cast<const BYTE*>(domain),sizeof(domain)-1},r.cbRpId,r.pbRpId));
        require(r.cbClientDataHash == 32 && r.pbClientDataHash && !cancelled);
        validate(r);
        trace("policy-accepted");
        verify(req,true);
        trace("hello-verified");
        if (cancelled) throw HRESULT(E_ABORT);
        auto next = make ? std::make_unique<Credential>() : nullptr;
        if (next) next->create();
        WEBAUTHN_PLUGIN_OPERATION_RESPONSE out{};
        encode(webauthn, next ? *next : *saved, make, {r.pbClientDataHash,32}, out);
        trace("encoded");
        std::unique_ptr<BYTE,decltype(&CoTaskMemFree)> buffer(out.pbEncodedResponse,CoTaskMemFree);
        std::lock_guard guard(state);
        if (cancelled) throw HRESULT(E_ABORT);
        if (next) {
            PLUGIN_API(WebAuthNPluginAuthenticatorAddCredentials);
            WEBAUTHN_PLUGIN_CREDENTIAL_DETAILS details{32,next->id.data(),testRp,L"Relay Test",
                                                       sizeof(userId),userId,username,username};
            check(WebAuthNPluginAuthenticatorAddCredentialsFn(probeId,1,&details));
            saved = std::move(next);
        }
        response = out;
        buffer.release();
    }
    HRESULT handle(bool make, PCWEBAUTHN_PLUGIN_OPERATION_REQUEST req,
                   PWEBAUTHN_PLUGIN_OPERATION_RESPONSE response) noexcept {
        if (!response) return E_POINTER;
        *response = {};
        if (!req || !req->cbEncodedRequest || !req->pbEncodedRequest || req->cbEncodedRequest > 65536 ||
            !req->cbRequestSignature || !req->pbRequestSignature || req->transactionId == GUID_NULL ||
            req->requestType != WEBAUTHN_PLUGIN_REQUEST_TYPE_CTAP2_CBOR) return E_INVALIDARG;
        try {
            std::unique_lock serial(operation,std::try_to_lock);
            if (!serial) return HRESULT_FROM_WIN32(ERROR_BUSY);
            verify(*req,false);
            trace("operation-verified");
            {
                std::lock_guard guard(state);
                require(seen.size() < 16 && std::find(seen.begin(),seen.end(),req->transactionId) == seen.end());
                seen.push_back(req->transactionId);
                active = req->transactionId;
                cancelled = false;
            }
            if (make) {
                PLUGIN_API(WebAuthNDecodeMakeCredentialRequest);
                PLUGIN_API(WebAuthNFreeDecodedMakeCredentialRequest);
                PWEBAUTHN_CTAPCBOR_MAKE_CREDENTIAL_REQUEST raw{};
                check(WebAuthNDecodeMakeCredentialRequestFn(req->cbEncodedRequest,req->pbEncodedRequest,&raw));
                std::unique_ptr<WEBAUTHN_CTAPCBOR_MAKE_CREDENTIAL_REQUEST,decltype(WebAuthNFreeDecodedMakeCredentialRequestFn)>
                    decoded(raw,WebAuthNFreeDecodedMakeCredentialRequestFn);
                require(raw != nullptr);
                complete(*decoded,*req,*response);
            } else {
                PLUGIN_API(WebAuthNDecodeGetAssertionRequest);
                PLUGIN_API(WebAuthNFreeDecodedGetAssertionRequest);
                PWEBAUTHN_CTAPCBOR_GET_ASSERTION_REQUEST raw{};
                check(WebAuthNDecodeGetAssertionRequestFn(req->cbEncodedRequest,req->pbEncodedRequest,&raw));
                std::unique_ptr<WEBAUTHN_CTAPCBOR_GET_ASSERTION_REQUEST,decltype(WebAuthNFreeDecodedGetAssertionRequestFn)>
                    decoded(raw,WebAuthNFreeDecodedGetAssertionRequestFn);
                require(raw != nullptr);
                complete(*decoded,*req,*response);
            }
            return S_OK;
        } catch (HRESULT hr) { return hr; }
          catch (...) { return E_FAIL; }
    }
};
static Session session;

class ProbePlugin final : public wrl::RuntimeClass<wrl::RuntimeClassFlags<wrl::ClassicCom>,IPluginAuthenticator> {
public:
    HRESULT STDMETHODCALLTYPE MakeCredential(PCWEBAUTHN_PLUGIN_OPERATION_REQUEST r,
                                            PWEBAUTHN_PLUGIN_OPERATION_RESPONSE out) override {
        trace("make");
        auto hr = session.handle(true,r,out);
        trace("make-result",hr);
        return hr;
    }
    HRESULT STDMETHODCALLTYPE GetAssertion(PCWEBAUTHN_PLUGIN_OPERATION_REQUEST r,
                                         PWEBAUTHN_PLUGIN_OPERATION_RESPONSE out) override {
        trace("get");
        auto hr = session.handle(false,r,out);
        trace("get-result",hr);
        return hr;
    }
    HRESULT STDMETHODCALLTYPE GetLockStatus(PLUGIN_LOCK_STATUS* out) override {
        if (!out) return E_POINTER;
        *out = PluginLocked;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE CancelOperation(PCWEBAUTHN_PLUGIN_CANCEL_OPERATION_REQUEST r) override {
        if (!r || r->transactionId == GUID_NULL) return E_INVALIDARG;
        std::lock_guard guard(session.state);
        if (session.active != r->transactionId) return NTE_NOT_FOUND;
        session.cancelled = true;
        trace("cancel");
        return S_OK;
    }
};

static int serveProbe(HMODULE dll) {
    webauthn = dll;
    auto factory = wrl::Make<wrl::SimpleClassFactory<ProbePlugin>>();
    DWORD cookie{};
    if (!factory || FAILED(CoRegisterClassObject(probeId, factory.Get(), CLSCTX_LOCAL_SERVER,
                                                 REGCLS_MULTIPLEUSE, &cookie))) return 7;
    const auto deadline = GetTickCount64() + 410000;
    auto stateFn = resolve<decltype(&WebAuthNPluginGetAuthenticatorState)>(dll,"WebAuthNPluginGetAuthenticatorState");
    AUTHENTICATOR_STATE state{};
    while (stateFn && GetTickCount64() < deadline) {
        Sleep(300);
        if (stateFn(probeId,&state) == NTE_NOT_FOUND) break;
    }
    CoRevokeClassObject(cookie);
    return 0;
}

// Exercise the same policy as the COM callbacks with synthetic decoded inputs.
static int testPolicy() {
    Session fixture;
    WEBAUTHN_CTAPCBOR_MAKE_CREDENTIAL_REQUEST make{};
    WEBAUTHN_CTAPCBOR_GET_ASSERTION_REQUEST get{};
    WEBAUTHN_USER_ENTITY_INFORMATION user{1,sizeof(userId),const_cast<BYTE*>(userId),username,nullptr,username};
    WEBAUTHN_COSE_CREDENTIAL_PARAMETER alg{1,WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,-7};
    make.pUserInformation = &user;
    make.WebAuthNCredentialParameters = {1,&alg};
    const auto accepted = [&](const auto& r) {
        try { fixture.validate(r); return true; } catch (HRESULT) { return false; }
    };
    if (!accepted(make) || accepted(get)) return 1;
    user.pwszName = L"another-test";
    if (accepted(make)) return 1;
    user.pwszName = username;
    alg.lAlg = -257;
    if (accepted(make)) return 1;
    alg.lAlg = -7;
    fixture.saved = std::make_unique<Credential>();
    if (accepted(make) || !accepted(get)) return 1;
    WEBAUTHN_CREDENTIAL_EX item{};
    item.cbId = 32;
    item.pbId = fixture.saved->id.data();
    auto entry = &item;
    get.CredentialList = {1,&entry};
    if (!accepted(get)) return 1;
    item.cbId = 31;
    if (accepted(get)) return 1;
    std::puts("synthetic_policy=ok");
    return 0;
}
