#pragma once
#include <bcrypt.h>
#include <wincrypt.h>
#include <algorithm>
#include <array>
#include <memory>
#include <span>
#include <vector>

// All state belongs to one synthetic account in the COM server process.
// No on-disk keys, private key export, sync, or real relying parties.
using Bytes = std::vector<BYTE>;
using View = std::span<const BYTE>;
using Key = std::unique_ptr<void, decltype(&BCryptDestroyKey)>;
constexpr char domain[] = "relay-passkey.test";
constexpr BYTE userId[] = {0x52, 0x45, 0x4c, 0x41, 0x59};
constexpr auto username = L"relay-test";

inline void check(HRESULT hr) {
    if (FAILED(hr)) throw hr;
}
inline void require(bool value) {
    if (!value) throw HRESULT(E_INVALIDARG);
}
inline bool equal(View expected, DWORD n, const BYTE* data) {
    return data && expected.size() == n && std::equal(expected.begin(), expected.end(), data);
}
inline std::array<BYTE,32> digest(View data) {
    std::array<BYTE,32> result{};
    check(BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0, const_cast<BYTE*>(data.data()),
                     static_cast<ULONG>(data.size()), result.data(), 32));
    return result;
}
inline Bytes derSignature(std::array<BYTE,64> raw) {
    // Windows encodes unsigned little-endian integers as a DER SEQUENCE.
    std::reverse(raw.begin(), raw.begin() + 32);
    std::reverse(raw.begin() + 32, raw.end());
    CERT_ECC_SIGNATURE parts{{32,raw.data()}, {32,raw.data()+32}};
    Bytes der(72);
    DWORD n = 72;
    if (!CryptEncodeObject(X509_ASN_ENCODING, X509_ECC_SIGNATURE, &parts, der.data(), &n))
        throw HRESULT_FROM_WIN32(GetLastError());
    der.resize(n);
    return der;
}

struct Credential {
    Key key{nullptr, BCryptDestroyKey};
    std::array<BYTE,32> id{};

    void create() {
        require(!key);
        check(BCryptGenRandom(nullptr, id.data(), 32, BCRYPT_USE_SYSTEM_PREFERRED_RNG));
        BCRYPT_KEY_HANDLE handle{};
        check(BCryptGenerateKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, &handle, 256, 0));
        key.reset(handle);
        check(BCryptFinalizeKeyPair(handle, 0));
    }
    bool matches(const WEBAUTHN_CREDENTIAL_LIST& list) const {
        for (DWORD i=0; i<list.cCredentials; ++i) {
            auto item = list.ppCredentials[i];
            if (item && equal(id, item->cbId, item->pbId)) return true;
        }
        return false;
    }
    Bytes data(bool registration) const {
        const auto hash = digest({reinterpret_cast<const BYTE*>(domain), sizeof(domain)-1});
        Bytes out(hash.begin(), hash.end());
        // UP + UV, optional attested data. Non-backup, no signature counter.
        out.insert(out.end(), {static_cast<BYTE>(registration ? 0x45 : 0x05),0,0,0,0});
        if (!registration) return out;
        out.insert(out.end(), std::begin(aaguid), std::end(aaguid));
        out.insert(out.end(), {0,32});
        out.insert(out.end(), id.begin(), id.end());
        BYTE pub[sizeof(BCRYPT_ECCKEY_BLOB)+64]{};
        DWORD n{};
        check(BCryptExportKey(key.get(), nullptr, BCRYPT_ECCPUBLIC_BLOB, pub, sizeof(pub), &n, 0));
        require(n == sizeof(pub));
        const auto xy = pub + sizeof(BCRYPT_ECCKEY_BLOB);
        // COSE_Key: EC2, ES256, P-256.
        out.insert(out.end(), {0xa5,1,2,3,0x26,0x20,1,0x21,0x58,32});
        out.insert(out.end(), xy, xy+32);
        out.insert(out.end(), {0x22,0x58,32});
        out.insert(out.end(), xy+32, xy+64);
        return out;
    }
    Bytes sign(View auth, View clientHash) const {
        require(clientHash.size() == 32);
        Bytes input(auth.begin(), auth.end());
        input.insert(input.end(), clientHash.begin(), clientHash.end());
        auto hash = digest(input);
        std::array<BYTE,64> raw{};
        DWORD n{};
        check(BCryptSignHash(key.get(), nullptr, hash.data(), 32, raw.data(), 64, &n, 0));
        require(n == 64);
        return derSignature(raw);
    }
};

inline void encode(HMODULE dll, Credential& cred, bool make, View hash,
                   WEBAUTHN_PLUGIN_OPERATION_RESPONSE& out) {
    auto auth = cred.data(make);
    if (make) {
        auto fn = resolve<decltype(&WebAuthNEncodeMakeCredentialResponse)>(dll, "WebAuthNEncodeMakeCredentialResponse");
        require(fn != nullptr);
        WEBAUTHN_CREDENTIAL_ATTESTATION att{};
        att.dwVersion = WEBAUTHN_CREDENTIAL_ATTESTATION_CURRENT_VERSION;
        att.pwszFormatType = WEBAUTHN_ATTESTATION_TYPE_NONE;
        att.pbAuthenticatorData = auth.data();
        att.cbAuthenticatorData = static_cast<DWORD>(auth.size());
        check(fn(&att, &out.cbEncodedResponse, &out.pbEncodedResponse));
    } else {
        auto fn = resolve<decltype(&WebAuthNEncodeGetAssertionResponse)>(dll, "WebAuthNEncodeGetAssertionResponse");
        require(fn != nullptr);
        auto sig = cred.sign(auth, hash);
        WEBAUTHN_CTAPCBOR_GET_ASSERTION_RESPONSE result{};
        auto& a = result.WebAuthNAssertion;
        a.dwVersion = WEBAUTHN_ASSERTION_CURRENT_VERSION;
        a.Credential = {WEBAUTHN_CREDENTIAL_CURRENT_VERSION, 32, cred.id.data(), WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY};
        a.cbAuthenticatorData = static_cast<DWORD>(auth.size());
        a.pbAuthenticatorData = auth.data();
        a.cbSignature = static_cast<DWORD>(sig.size());
        a.pbSignature = sig.data();
        a.cbUserId = sizeof(userId);
        a.pbUserId = const_cast<BYTE*>(userId);
        WEBAUTHN_USER_ENTITY_INFORMATION user{1,a.cbUserId,a.pbUserId,username,nullptr,username};
        result.pUserInformation = &user;
        result.dwNumberOfCredentials = 1;
        check(fn(&result, &out.cbEncodedResponse, &out.pbEncodedResponse));
    }
}

inline int testCredential(HMODULE dll) {
    try {
        Credential c;
        c.create();
        std::array<BYTE,32> challenge{};
        check(BCryptGenRandom(nullptr, challenge.data(), 32, BCRYPT_USE_SYSTEM_PREFERRED_RNG));
        for (bool make : {true, false}) {
            WEBAUTHN_PLUGIN_OPERATION_RESPONSE out{};
            encode(dll, c, make, challenge, out);
            require(out.pbEncodedResponse && out.cbEncodedResponse);
            CoTaskMemFree(out.pbEncodedResponse);
        }
        // Independent verification in the WebView2 test page, using public data only.
        auto auth = c.data(false);
        auto print = [](View v) { for (BYTE b : v) std::printf("%02x", b); std::puts(""); };
        print(c.data(true));
        print(auth);
        print(challenge);
        print(c.sign(auth, challenge));
        return 0;
    } catch (HRESULT hr) {
        std::printf("credential_test=%08lx\n", hr);
        return 1;
    }
}
