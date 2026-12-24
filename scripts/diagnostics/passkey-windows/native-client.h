#pragma once
#include <fstream>
#include <string>

// Control experiment: a native relying party, fixed to the same synthetic
// account and RP as the page. Never fall back to a different authenticator.
static Bytes testAuthenticator(HMODULE dll, bool diagnostic = false) {
    auto list = resolve<decltype(&WebAuthNGetAuthenticatorList)>(dll, "WebAuthNGetAuthenticatorList");
    auto freeList = resolve<decltype(&WebAuthNFreeAuthenticatorList)>(dll, "WebAuthNFreeAuthenticatorList");
    require(list && freeList);
    PWEBAUTHN_AUTHENTICATOR_DETAILS_LIST raw{};
    // Build 28000 rejects null options even though the SDK marks them optional.
    WEBAUTHN_AUTHENTICATOR_DETAILS_OPTIONS options{WEBAUTHN_AUTHENTICATOR_DETAILS_OPTIONS_CURRENT_VERSION};
    check(list(&options, &raw));
    std::unique_ptr<WEBAUTHN_AUTHENTICATOR_DETAILS_LIST,decltype(freeList)> owned(raw,freeList);
    require(raw != nullptr);
    Bytes id;
    bool relatedName = false;
    for (DWORD i = 0; i < raw->cAuthenticatorDetails; ++i) {
        auto entry = raw->ppAuthenticatorDetails[i];
        if (!entry || !entry->pwszAuthenticatorName) continue;
        const std::wstring_view name(entry->pwszAuthenticatorName);
        if (name.starts_with(L"Zenith Relay")) relatedName = true;
        if (name != probeName) continue;
        require(id.empty() && entry->cbAuthenticatorId && entry->pbAuthenticatorId);
        id.assign(entry->pbAuthenticatorId, entry->pbAuthenticatorId + entry->cbAuthenticatorId);
    }
    if (diagnostic) std::printf("native-list count=%lu relay-prefix=%d exact=%d\n",
        raw->cAuthenticatorDetails, relatedName, !id.empty());
    return id;
}

static int checkNativeList(HMODULE dll) {
    try {
        testAuthenticator(dll,true);
        return 0;
    } catch (HRESULT hr) {
        std::printf("native-list=%08lx\n",hr);
        return 1;
    }
}

static std::string clientJson(bool make) {
    BYTE random[32]{};
    check(BCryptGenRandom(nullptr,random,sizeof(random),BCRYPT_USE_SYSTEM_PREFERRED_RNG));
    char challenge[48]{};
    DWORD n = sizeof(challenge);
    if (!CryptBinaryToStringA(random,sizeof(random),CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF,challenge,&n))
        throw HRESULT_FROM_WIN32(GetLastError());
    std::string encoded(challenge);
    std::replace(encoded.begin(),encoded.end(),'+','-');
    std::replace(encoded.begin(),encoded.end(),'/','_');
    while (encoded.ends_with('=')) encoded.pop_back();
    return std::string("{\"type\":\"webauthn.") + (make ? "create" : "get") +
        "\",\"challenge\":\"" + encoded + "\",\"origin\":\"https://" + domain + "\",\"crossOrigin\":false}";
}

static WEBAUTHN_CLIENT_DATA clientData(std::string& json) {
    return {WEBAUTHN_CLIENT_DATA_CURRENT_VERSION,static_cast<DWORD>(json.size()),
            reinterpret_cast<BYTE*>(json.data()),WEBAUTHN_HASH_ALGORITHM_SHA_256};
}

// Parse only the probe's fixed-length ES256 COSE key. This is not a general RP.
static void verifyNative(View registration, View id, View auth, View clientHash, View der) {
    const auto rpHash = digest({reinterpret_cast<const BYTE*>(domain),sizeof(domain)-1});
    require(registration.size() == 164 && auth.size() == 37 && id.size() == 32 && clientHash.size() == 32);
    require(equal(rpHash,32,registration.data()) && equal(rpHash,32,auth.data()));
    require(registration[32] == 0x45 && auth[32] == 5 && registration[53] == 0 && registration[54] == 32);
    require(equal(id,32,registration.data()+55));
    constexpr BYTE cose[] = {0xa5,1,2,3,0x26,0x20,1,0x21,0x58,32};
    constexpr BYTE y[] = {0x22,0x58,32};
    require(equal(cose,sizeof(cose),registration.data()+87) && equal(y,sizeof(y),registration.data()+129));
    struct { BCRYPT_ECCKEY_BLOB header; BYTE xy[64]; } pub{{BCRYPT_ECDSA_PUBLIC_P256_MAGIC,32},{}};
    std::copy_n(registration.data()+97,32,pub.xy);
    std::copy_n(registration.data()+132,32,pub.xy+32);
    BCRYPT_KEY_HANDLE handle{};
    check(BCryptImportKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE,nullptr,BCRYPT_ECCPUBLIC_BLOB,&handle,
                              reinterpret_cast<BYTE*>(&pub),sizeof(pub),0));
    Key publicKey(handle,BCryptDestroyKey);
    require(der.size() >= 8 && der.size() <= 72);
    CERT_ECC_SIGNATURE* parts{};
    DWORD length{};
    if (!CryptDecodeObjectEx(X509_ASN_ENCODING,X509_ECC_SIGNATURE,der.data(),static_cast<DWORD>(der.size()),
                             CRYPT_DECODE_ALLOC_FLAG,nullptr,&parts,&length)) throw HRESULT_FROM_WIN32(GetLastError());
    std::unique_ptr<void,decltype(&LocalFree)> owned(parts,LocalFree);
    std::array<BYTE,64> raw{};
    size_t offset = 0;
    for (auto part : {parts->r,parts->s}) {
        require(part.cbData && part.cbData <= 32);
        offset += 32;
        std::reverse_copy(part.pbData,part.pbData+part.cbData,raw.data()+offset-part.cbData);
    }
    auto canonical = derSignature(raw);
    require(std::ranges::equal(canonical,der));
    Bytes message(auth.begin(),auth.end());
    message.insert(message.end(),clientHash.begin(),clientHash.end());
    auto hash = digest(message);
    if (BCryptVerifySignature(handle,nullptr,hash.data(),32,raw.data(),64,0) < 0)
        throw HRESULT(NTE_BAD_SIGNATURE);
}

static int testNativeVerifier() {
    try {
        Credential c;
        c.create();
        auto json = clientJson(false);
        auto data = clientData(json);
        auto hash = digest({data.pbClientDataJSON,data.cbClientDataJSON});
        auto registration = c.data(true);
        auto auth = c.data(false);
        auto signature = c.sign(auth,hash);
        verifyNative(registration,c.id,auth,hash,signature);
        hash[0] ^= 1;
        try { verifyNative(registration,c.id,auth,hash,signature); return 1; }
        catch (HRESULT hr) { if (hr != NTE_BAD_SIGNATURE) throw; }
        std::puts("native-verifier=ok");
        return 0;
    } catch (HRESULT hr) {
        std::printf("native-verifier=%08lx\n",hr);
        return 1;
    }
}

// A fresh package directory is created for each run. The negative COM
// self-tests must never count as a successful provider creation.
static bool createdByProbe(std::istream& callbacks) {
    std::string line;
    while (std::getline(callbacks,line))
        if (line == "callback=make-result hr=00000000") return true;
    return false;
}

static int nativeClient(HMODULE dll, bool picker) {
    const char* stage = "provider-selection";
    try {
        Bytes target;
        if (!picker) {
            target = testAuthenticator(dll,true);
            for (int i = 0; target.empty() && i < 10; ++i) {
                Sleep(500);
                target = testAuthenticator(dll,i == 9);
            }
            if (target.empty()) {
                std::puts("No exact test provider in Windows list. No credential requested.");
                return 8;
            }
        } else {
            std::ifstream before("package\\callbacks.log");
            require(before.good() && !createdByProbe(before));
            std::puts("native-picker=system");
        }
        auto window = CreateWindowExW(0,L"STATIC",L"Zenith Relay — relay-passkey.test",
            WS_OVERLAPPED | WS_CAPTION | WS_VISIBLE,CW_USEDEFAULT,CW_USEDEFAULT,460,100,
            nullptr,nullptr,GetModuleHandleW(nullptr),nullptr);
        require(window != nullptr);
        struct Owner { HWND hwnd; ~Owner() { DestroyWindow(hwnd); } } owner{window};
        if (MessageBoxW(window,L"Создать временный ключ и проверить вход на relay-passkey.test?\n"
                L"Выбери только «Zenith Relay (local test)». Если его нет, нажми «Отмена».",probeName,
                MB_OKCANCEL | MB_DEFBUTTON2 | MB_SETFOREGROUND) != IDOK) return 2;
        stage = "make";
        WEBAUTHN_RP_ENTITY_INFORMATION rp{1,testRp,L"Relay Test",nullptr};
        WEBAUTHN_USER_ENTITY_INFORMATION user{1,sizeof(userId),const_cast<BYTE*>(userId),username,nullptr,username};
        WEBAUTHN_COSE_CREDENTIAL_PARAMETER alg{1,WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,-7};
        WEBAUTHN_COSE_CREDENTIAL_PARAMETERS params{1,&alg};
        auto createJson = clientJson(true);
        auto createData = clientData(createJson);
        WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS make{};
        make.dwVersion = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_9;
        make.dwTimeoutMilliseconds = 90000;
        make.bRequireResidentKey = TRUE;
        make.dwUserVerificationRequirement = WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED;
        make.dwAttestationConveyancePreference = WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE;
        make.cbAuthenticatorId = static_cast<DWORD>(target.size());
        make.pbAuthenticatorId = picker ? nullptr : target.data();
        PWEBAUTHN_CREDENTIAL_ATTESTATION att{};
        check(WebAuthNAuthenticatorMakeCredential(window,&rp,&user,&params,&createData,&make,&att));
        std::unique_ptr<WEBAUTHN_CREDENTIAL_ATTESTATION,decltype(&WebAuthNFreeCredentialAttestation)>
            registration(att,WebAuthNFreeCredentialAttestation);
        if (picker) {
            std::ifstream after("package\\callbacks.log");
            if (!createdByProbe(after)) {
                std::puts("Windows returned a credential without a successful Relay creation callback. Sign-in skipped.");
                return 9;
            }
        }
        require(att && att->pbCredentialId && att->cbCredentialId == 32 && att->pbAuthenticatorData);
        std::puts("native-make=ok");
        stage = "get";
        auto getJson = clientJson(false);
        auto getData = clientData(getJson);
        WEBAUTHN_CREDENTIAL_EX allowed{1,att->cbCredentialId,att->pbCredentialId,WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,0};
        auto item = &allowed;
        WEBAUTHN_CREDENTIAL_LIST list{1,&item};
        WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS get{};
        get.dwVersion = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS_VERSION_9;
        get.dwTimeoutMilliseconds = 90000;
        get.dwUserVerificationRequirement = WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED;
        get.pAllowCredentialList = &list;
        get.cbAuthenticatorId = make.cbAuthenticatorId;
        get.pbAuthenticatorId = make.pbAuthenticatorId;
        PWEBAUTHN_ASSERTION a{};
        check(WebAuthNAuthenticatorGetAssertion(window,testRp,&getData,&get,&a));
        std::unique_ptr<WEBAUTHN_ASSERTION,decltype(&WebAuthNFreeAssertion)> assertion(a,WebAuthNFreeAssertion);
        stage = "verify";
        View id(att->pbCredentialId,att->cbCredentialId);
        require(a && a->pbAuthenticatorData && a->pbSignature && equal(id,a->Credential.cbId,a->Credential.pbId));
        require(equal(userId,a->cbUserId,a->pbUserId));
        verifyNative({att->pbAuthenticatorData,att->cbAuthenticatorData},id,
            {a->pbAuthenticatorData,a->cbAuthenticatorData},digest({getData.pbClientDataJSON,getData.cbClientDataJSON}),
            {a->pbSignature,a->cbSignature});
        std::puts("native-interactive-verified");
        return 0;
    } catch (HRESULT hr) {
        std::printf("native-%s=%08lx\n",stage,hr);
        return 1;
    }
}
