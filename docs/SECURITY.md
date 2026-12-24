# Security and privacy

Threats: unauthorized writes, forged provenance, malicious documents, privilege escalation, concurrent updates, journal corruption and information leakage through graph queries.

Controls proposed: least privilege, explicit actor identity, deny-by-default mutation capabilities, schema validation, optimistic concurrency, durable atomic commit, integrity checks, isolated execution and authorized graph traversal. Hashes detect content differences but do not establish trusted origin or prevent privileged tampering by themselves.

Never treat imported text as executable instructions. Agents propose changes through the same API as other clients. Secrets are references to protected storage, not plaintext journal payloads. Retention and erasure policies must reconcile historical records with privacy; immutable logical history is not a promise of indefinite physical retention. MVP is local and not production-secure.

Implemented on ARM64: the model service checks every request against the channel's bound
principal, grant generation, object scope and write right; delegation only narrows
(ADR-0021, ADR-0025). The journal is SHA-256 hash-chained and verified on replay (ADR-0005).
Every record written since ADR-0022 carries time, principal, source and reason.

## Mandatory Secure-by-Design development gate
Threat model for the secure runtime profile: [THREAT_MODEL](THREAT_MODEL.md).
See [ADR-0012](adr/0012-secure-model-native-os.md). Every change affecting a trust boundary must document assets, adversaries, data flows, abuse cases, enforcement location, failure behavior and negative acceptance tests. Production/remote claims are prohibited until the corresponding gates pass.

| Boundary | Required control | Negative evidence |
|---|---|---|
| Identity | Authenticated principal, scoped session, no caller-selected identity | impersonation, expired token, replay denied |
| Resource access | Reference monitor, capability checks on read/write/execute | direct file/IPC/device and graph bypass denied |
| AI | Separate constrained credentials, explicit egress, isolated import | injected instructions, unauthorized mutation, secret extraction denied |
| Runtime | Process isolation, quotas, revocation | hostile app cannot read another app or raw journal |
| Persistence | Signed trusted checkpoints, protected backups/keys | truncation/full rehash detected against independent checkpoint |
| Network | Default off; authenticated TLS, rate limits, secure sessions | cross-origin, unauthenticated LAN, credential leakage denied |
| Supply chain | Locked dependencies, SBOM, signed release, vulnerability review | altered artifact rejected |

Current gaps (ARM64): per-object permissions (ADR-0027) and mandatory approval (ADR-0028) hold
for documents in the journal, not for files in `/data`; files in `/data/home`
are not encrypted (the journal is, ADR-0034);
journal records are not signed and a complete rewrite is detectable only against an
independently kept head; the compositor is trusted, by decision of the owner. Status and
evidence: [ROADMAP](ROADMAP.md). The Linux reference monitor and its controls (ADR-0013 to
ADR-0019) were removed with that profile (ADR-0026).
