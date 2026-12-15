# HTTP Validator Cache

The HTTP cache holds disposable validator metadata and a reusable response body. It does not establish ownership of published destination files; ownership remains in the synchronization manifest.

## Cache identity and validation

A cache record binds the requested URL key to the effective response URL key. It also records the validator, content path, HTML classification, expected size, and body hash. The URL keys are digests rather than stored URL strings.

Cache records and bodies are used only when their files are regular, the metadata is valid, and the body passes size and BLAKE3 verification. A corrupt, missing, or incompatible cache entry is treated as a miss.

## Conditional requests and storage

Validators are accepted only for cacheable responses. `no-store` and wildcard `Vary` responses are not reusable. A not-modified response must agree with cached response metadata and have a verified body; otherwise retrieval retries without the validator.

The body and record are replaced separately. An interruption between replacements can cause a cache miss, but cannot alter synchronization ownership.
