# ColorOS OOBKEY & NDSF Silent Reconnect Notes

Reverse-engineering notes from ColorOS 17 `com.oplus.pantaconnect` (`LanServerImpl`, `SenselessNetworkingImpl`, `ScpOobKey`) and official Windows `devicespace.exe` (`ndsf` + `connection::protocol::authenticate::oobkey`).

## Why PC → Phone `UKEY2` Always Shows a Confirmation Popup

In ColorOS `LanServerImpl` (`com.oplus.pantaconnect.connectionservice.lan.z.e`):

```java
if (lVar.u == ScpKeyType.OOBKEY (2) && lVar.t != ScpSyncData$LinkType.CLOUD) {
    return PairAction.ACCEPT; // silent, zero popup
}
// Otherwise (e.g. ScpKeyType.UKEY2 == 1):
// Always launches DeviceConnectDialogActivity (20s confirmation popup).
```

- **Phone → PC** inbound SCP connections have **no popup** on the phone because the PC acts as the SCP server and accepts immediately.
- **PC → Phone** outbound SCP connections are only accepted silently by ColorOS when authenticated with **`ScpKeyType::OOBKEY` (2)**.

## NDSF Cloud & TrustRing Architecture (Required for `OOBKEY`)

`OOBKEY` (`ScpMessageType::OOBKEY_BUILD = 5`, `OOBKEY_PROCESS = 6`, `OOBKEY_FINISHED = 7`) is backed by OPPO's NDSF (Nearby Device Security Framework) TrustRing:

1. **Regional NDSF Hosts**:
   - CN: `https://crypto-dsf-cn.allawntech.com`
   - SG: `https://crypto-dsf-sg.allawnos.com`
   - IN: `https://crypto-dsf-in.allawnos.com`
   - US: `https://crypto-dsf-us.allawnos.com`
   - FR: `https://crypto-dsf-fr.allawnos.com`
2. **OIPC Encrypted HTTP Layer** (`ndsf::cloud::cipher`, `ndsf::cloud::oipc`):
   - `GET/POST /crypto/cert/upgrade` fetches `cert_for_verification` and `cert_for_encryption` (X.509 pinned against OPPO's root cert).
   - Requests carry `x-dsf-domain`, `x-dsf-brand`, `dsftmpPublicKey`, `certVersion`, and `cipherInfo` headers with AES-GCM encrypted JSON bodies.
3. **TrustRing Provisioning** (`ndsf::cloud::account`, `ndsf::cloud::trustring`):
   - `/auth/accessToken` authenticates the logged-in OPPO `access_token`.
   - `/publicKey/accessToken` (JoinTrustRing) registers the PC's EC keypair and receives a server-signed `(key_id, key_version, key_signature)`.
   - `/keyList/accessToken` (PullTrustRing) downloads the signed public keys of all devices on the same OPPO account.
4. **Local SCP OOBKEY Negotiation** (`ndsf::negotiate::negotiator`):
   - Multi-step signed ECDH exchange inside SCP frames (`OOBKEY_BUILD` / `OOBKEY_PROCESS` / `OOBKEY_FINISHED`):
     `ClientVersion` ↔ `ServerVersion` → `ClientHello` ↔ `ServerHello` → `ClientKeyChange` ↔ `ServerKeyChange` → `ClientHandshakeFinished`.
   - Produces the 16/32-byte session key + 12-byte IV used to encrypt `SYNC_SECURE` and `interact hello`.
