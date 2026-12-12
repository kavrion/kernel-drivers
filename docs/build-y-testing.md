# Build y testing

Detalle canónico: [tecnica/04-errores-tests-estado.md](tecnica/04-errores-tests-estado.md).

## Cómo probar

```bash
cargo test -p kernel-drivers --offline
cargo check -p kernel-drivers --target x86_64-unknown-none --offline
cargo clippy -p kernel-drivers --target x86_64-unknown-none --offline -- -D warnings
```
