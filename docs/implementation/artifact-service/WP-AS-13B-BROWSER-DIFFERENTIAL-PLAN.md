# WP-AS-13B — SVG Browser Differential Validation

## Goal

Verify that SVGs accepted by the Artifact Service sanitizer remain inert when consumed by Chromium, Firefox, and WebKit in the browser contexts supported by downstream consumers.

This work extends WP-AS-13 / PR #24. It does not replace the parser-aware static gate and does not authorize production enablement.

## Test model

1. Generate a real SVG using the vendored SeeCode CLI with system fonts.
2. Pass the exact SVG bytes through the production Rust `svg_safety::inspect_svg` implementation via a test-only checker binary.
3. Only if the Rust checker accepts the SVG, serve it from a local HTTP test server.
4. Load the accepted SVG in Chromium, Firefox, and WebKit:
   - standalone document navigation;
   - `img`;
   - `object`;
   - `embed`;
   - `iframe`.
5. Record all browser requests and assert that accepted SVGs cause no secondary local or external requests and no script markers.
6. Run a rejected malicious control through the same checker and assert it is rejected. Load that control only against the loopback test server to prove the harness can observe script/network behavior without contacting the public internet.

## Isolation

- Browser routing aborts every request whose origin is not the loopback test server.
- The test server only exposes the fixture SVGs, the embed page, and inert local endpoints used by the negative control.
- No production credentials, tokens, database, or remote service are used.
- The checker binary is feature-gated and is not part of the production Worker image.

## Acceptance criteria

- The real SeeCode e7 output is accepted by the exact production sanitizer implementation.
- A known malicious control is rejected by the sanitizer.
- All three browser engines load accepted SVGs in all listed contexts without unexpected resource requests or script markers.
- Browser versions are recorded in CI output.
- Any browser-specific behavior that violates the invariant blocks the PR; the allowlist is not relaxed merely to make a browser pass.

## Explicit non-goals

- This is not a DOM re-serializer or a proof that all possible SVG input is safe.
- This does not validate API-side JSON Schema; that is WP-AS-14.
- This does not replace OS/container network isolation or Worker DeathConfirmed requirements.
