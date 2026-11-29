# ToDo — Revisión de `ziso_compressor`

Revisión hecha sobre el estado actual del repositorio (`src/`), compilando y probando con archivos sintéticos en `/tmp/opencode`.
`cargo fmt --check` pasa. `cargo clippy` da 9 avisos. `cargo test` ejecuta 0 tests.

Leyenda: `[P0]` crítico / corrupción de datos, `[P1]` robustez, `[P2]` rendimiento, `[P3]` calidad/CI.

---

## P0 — Bugs críticos (reproducidos)

- [x] **`--hdl-fix` corrompe el ZSO** — `src/compressor.rs:536-558`
  - El padding se escribe en `24 + tamaño_del_índice`, no al final de los datos; sobrescribe el inicio de los bloques.
  - Reproducido: ISO de 8 MB con `--hdl-fix` → bloque 0 a cero, descompresión falla, el tamaño no cambia.
  - **Hecho**: el writer ahora hace `seek(SeekFrom::Start(outfile_current_pos))` antes de padear y calcula el padding con `(2048 - (pos % 2048)) % 2048`. También activa el `kill_switch` si falla el seek o la escritura del padding.
  - **Test de regresión**: `tests/hdl_fix.rs` comprueba tamaño múltiplo de 2048 y roundtrip exacto.

- [x] **No se descomprime si el primer bloque está sin comprimir** — `src/decompressor.rs:82`
  - Compara `index_table[0]` sin enmascarar el bit 31 (`0x80000000`).
  - Reproducido: 8 MB de `/dev/urandom` → comprime, pero al descomprimir falla con `The first entry of the index table must match ... 15656`.
  - **Hecho**: añadidas `INDEX_POSITION_MASK` y `INDEX_UNCOMPRESSED_FLAG` en `src/types.rs`; se enmascaran la primera y la última entrada del índice y se usan las constantes en compresor y descompresor.
  - **Test de regresión**: `tests/roundtrip.rs` comprueba que el primer bloque queda crudo (bit 31) y que el roundtrip coincide. Verificado además que un `.zso` antiguo con el bit 31 se descomprime correctamente.

- [x] **Archivos >2 GB: los bloques crudos meten padding en la salida** — `src/decompressor.rs`
  - El compresor guarda `blocksize` con el padding de alineación; el descompresor copia esos bytes tal cual.
  - Reproducido: archivo de 2.147.484.583 B con último bloque crudo de 935 B → salida 1 B más grande y hash distinto.
  - **Hecho**: `expected_block_size(original_size, block_size, block_index)` = `min(block_size, original_size - i*block_size)`; los bloques crudos copian solo ese tamaño real, y el padding de alineación se ignora. Los bloques comprimidos prueban los posibles tamaños comprimidos (`decompress_padded_block`) porque el padding no forma parte del stream LZ4.
  - **Test de regresión**: `tests/raw_block_padding.rs` (`#[ignore]`, archivo sparse >2 GB con cola incompresible; `cargo test --test raw_block_padding -- --ignored`), test unitario `last_block_size_ignores_alignment_padding`, y test sintético `tests/high_pos_shift.rs`. Verificado con un ISO real de 2.147.484.583 B (tamaño + MD5 coinciden).
  - Bug adicional encontrado y arreglado: el descompresor no hacía `seek` al inicio de los datos (`current_pos`) tras leer el índice; con `pos_shift=3/4` hay un hueco de alineación y todas las lecturas iban 4 bytes antes.

- [x] **`padding_calculator` alinea mal** — `src/utils.rs:19`
  - Usa `pos_shift` en vez de `1 << pos_shift`.
  - Para `pos_shift=2` funciona por casualidad; para `pos_shift=3` (>8 GB) y `4` (>16 GB) el inicio de datos queda desalineado y el índice trunca posiciones.
  - Reproducido: archivo de 8.589.938.688 B → comprime, pero al descomprimir falla con `file size doesn't match ... must be 117441584 ... got 117441590`.
  - **Hecho**: `padding_calculator(pos_shift, position) = position.div_ceil(1 << pos_shift) * (1 << pos_shift)` con `1u64.checked_shl(pos_shift)`; shift inválido (>=64) devuelve `position`. Se usa para el inicio de datos en el compresor (`compressor.rs`) y para saltar el hueco de alineación antes de leer los datos en el descompresor (`decompressor.rs`, `seek(SeekFrom::Start(current_pos))`, que es lo que realmente corregía el desalineado tras arreglar `padding_calculator`).
  - **Tests**: unitarios `padding_calculator_aligns_to_power_of_two`, `padding_calculator_result_is_aligned` (`pos_shift` 0..4), `padding_calculator_invalid_shift_does_not_panic`; `tests/high_pos_shift.rs` (hueco de alineación real); repro verificada con ISO sparse de 8.589.938.688 B (sin `file size doesn't match`, `.zso` cuadra con el índice, roundtrip `cmp` idéntico).

- [x] **Entrada == salida destruye el archivo de entrada** — `src/main.rs`
  - No se comparan las rutas; con `--force` se trunca el input antes de leerlo.
  - Reproducido: `ziso same.iso same.iso --force` → 8 MB → 45 B y panic `index out of bounds: the len is 1 but the index is 1`.
  - **Hecho**: `ensure_distinct_files` canonicaliza (`std::fs::canonicalize`, con fallback a ruta literal si la salida aún no existe) entrada y salida y rechaza si se refieren al mismo archivo, **antes** de `open_output_file` (truncate); vale con y sin `--force`. 
  - La parte de escribir a `.tmp` + `sync_all` + renombrar atómico se deja en **P1 "Archivo de salida parcial si falla la operación"** (el bug P0 concreto —no destruir el input— queda resuelto aquí).
  - **Tests**: `tests/input_output_same_path.rs` (mismo path con/sin `--force`, y misma ruta con grafía distinta `./in.iso`; error claro + archivo intacto); reproducción real 8 MB `--force`.
  - Changelog: `README.md` 1.0.1.

- [x] **`--threads 0` cuelga o genera salida inválida** — `src/args.rs`
  - Sin workers, la cola se llena y el reader queda bloqueado en `tx_in.send`; con archivos <64 MB termina sin datos y dice "success".
  - Reproducido: 150 MB con `-t 0` → timeout (código 124).
  - **Hecho**: `--threads` exige `>= 1`. `value_parser = parse_threads` (clap) rechaza `0`/no-numérico antes de arrancar; `run` re-valida `args.threads == 0`. (La sugerencia `range(1..)` no es directa porque `clap::value_parser!(usize)` devuelve `_AnonymousValueParser`.)
  - **Tests**: `tests/threads_zero.rs` (`--threads 0`/`-t 0` en compresión y descompresión → error + sin salida; `--threads 1` funciona).
  - Changelog: `README.md` 1.0.1.

- [x] **Panics si falla la creación de hilos** — `src/compressor.rs`; `src/decompressor.rs`
  - Se hace `is_err()` y luego `unwrap()`; si `spawn` falla, el programa paniquea. En `decompressor`, `is_err()` no hace `return` y `unwrap()` paniquea igualmente; `thread::spawn` del reporter paniquea si el SO no crea el hilo; `reporter_thread.join().unwrap()`.
  - **Hecho**: `thread::Builder::new().name(...).spawn(...).map_err(...)?` (`compressor`/`decompressor` devuelven `Result<(), String>`); eliminados `is_err()`+`unwrap()`, y `workers.push(worker?)`. `reader_thread`/`writer_thread` ya son `JoinHandle`, no `Result`. `reporter` usa `thread::Builder` + `?`; `reporter_thread.join()` no `unwrap`. (La sugerencia exacta del todo `propagar con ? / map_err` queda cumplida.)
  - No hay test que fuerce el fallo de `spawn`; la garantía es estructural (sin `unwrap` sobre el `io::Result`, sin `is_err` seguido de `unwrap`, sin `thread::spawn` que paniquea).
  - Changelog: `README.md` 1.0.1.

- [x] **Errores del writer no se propagan** — `src/compressor.rs`; `src/decompressor.rs`
  - Solo se loguean; puede imprimir "success" con el índice corrupto o el archivo incompleto.
  - **Hecho** (arreglo elegido: **activar `kill_switch` y comprobarlo al final**; `kill_switch` ya se verifica tras `join` antes de "success"). Se activa `writer_kill_switch` en:
    - compresor: `seek(SeekFrom::Start(24))` rewind del índice, `write_all(&index_table_u8)`, HDL `seek` + `write_all(padding)`, `output_file.flush()`; 
    - descompresor: `output_file.flush()`;
  - (los `write_all` de bloque ya activaban `writer_kill_switch`, y los `seek`/`write` del `HDL` de compresor también).
  - El `let _ = output_file.write_all(&header)` se cambia por `write_all(...).map_err(...)?`.
  - **Test**: `tests/writer_errors.rs` (`#[cfg(target_os="linux")]`): salida a `/dev/full` (`ENOSPC`) → no éxito + **no** imprime "success". (`--threads 0` ya protegido por paso 6; la creación de hilos por paso 7.)
  - Changelog: `README.md` 1.0.1.

---

## P1 — Robustez y correctitud

- [x] **Validar la cabecera ZSO** — `src/decompressor.rs`
  - `block_size == 0` → división por cero.
  - `pos_shift > 31` → shift inválido.
  - `original_size` enorme → reserva de índice enorme (OOM).
  - Índice no monótono → `ending - starting` underflow/panic.
  - `blocksize` mayor que `data.len()` → slice panic.
  - **Hecho**: validar `header_size == 24`, `version == 1`, `block_size != 0`, `pos_shift <= 4`; `blocks_count = original_size.div_ceil(block_size)` (sin `original_size + block_size - 1` overflow; `original_size==0`→0); `index_table_raw_size` con `checked_add`/`checked_mul`/`usize::try_from` y acotado a `24 + raw <= real_file_size` (no OOM); `try_into().unwrap()` → `map_err`; `padding_calculator`+`checked_shl`; índice monótono (`end >= start`) y `stored_size <= block_size + alignment`; `kill_switch` + el chequeo `data_end > message.data.len()` existente cubre `blocksize` > `data.len()`.
  - No se exige aún `block_size` múltiplo de 2048 (es el todo P1 aparte "Validar `--block-size` múltiplo de 2048", y `--block-size` CLI tampoco; no romper salida propia).
  - **Test**: `tests/zso_header_validation.rs` (baseline válido + rechazo `header_size`, `version`, `block_size==0`, `pos_shift>4`, `original_size=u64::MAX`, no monótono).
  - **Fuzzing**: pendiente `cargo-fuzz` (no se añade ahora).
  - **Hallazgo**: `block_size` múltiplo de 2048 no se valida; **magic**: `main::is_compressed_file` manda a *comprimir* lo que no sea `ZISO`; un `.zso` con magic inválido no llega a `decompressor`. Ver P1 "Validar `--block-size` múltiplo de 2048" y P1 "Detección de tipo solo por magic".
  - Changelog: `README.md` 1.0.1. (El `blocksize > data.len()` queda reforzado por la validación de monótono + `data_end` check del worker.)

- [x] **El descompresor usa el `--block-size` de la CLI en vez del header** — `src/decompressor.rs`
  - Si el ZSO se creó con `--block-size 131072` y se descomprime sin el flag, `queue_max_blocks=1024` → mensajes de hasta 128 MB y picos de RAM (medido: 270 MB de RSS para un archivo de 256 MB).
  - **Hecho**: `queue_max_blocks = (QUEUE_TRANSFER_SIZE / block_size).max(1)` con `block_size` de la cabecera (no `args.block_size`); `.max(1)` evita `0` (loop infinito).
  - `print_operation_info` (`src/main.rs`): muestra el `block_size` real; `peek_zso_block_size` lee `offset 16` del header y rebobina. 
  - No hay test que mida RSS; se comprueba la lógica + que la descompresión sin `--block-size` funciona. Changelog `README.md` 1.0.1.

- [ ] **Posible deadlock en errores** — `src/compressor.rs:172,209-214,374,572`; `src/decompressor.rs:172,211,366,480`
  - `shared_rx_in` sigue vivo en el hilo principal mientras se hace `join` del reader; si todos los workers mueren y el reader está bloqueado en `tx_in.send`, el `Receiver` nunca se libera y el `join` espera para siempre.
  - Arreglo: soltar `shared_rx_in` tras lanzar los workers, o usar `crossbeam-channel` + `select!` con el kill switch, o `send_timeout`.

- [ ] **Reporter thread** — `src/compressor.rs:115-158`; `src/decompressor.rs:116-159`
  - División por cero si `total_blocks == 0` (`compressor.rs:136`, `decompressor.rs:137`).
  - Imprime "100%" aunque haya error (`compressor.rs:127`, `decompressor.rs:128`).
  - `unwrap()` en el flush de stdout (panic con `| head`).
  - No se detiene en returns tempranos.
  - Arreglo: extraer un `Progress` común (valorar `indicatif`), proteger totales y usar `let _ =` en el flush.

- [x] **`let _ = output_file.write_all(&header)`** — `src/compressor.rs`
  - Ignora errores de escritura de la cabecera.
  - **Hecho** en P0 #8: `output_file.write_all(&header).map_err(...)?`. Changelog `README.md` 1.0.1.

- [ ] **Archivo de salida parcial si falla la operación**
  - No hay limpieza ni rename atómico.
  - Arreglo: escribir a `<output>.tmp`, `sync_all()` y renombrar al terminar; borrar el `.tmp` en error/Ctrl+C.

- [ ] **Archivo vacío** — `src/main.rs:101`
  - `is_compressed_file` hace `read_exact` de 4 bytes y falla con un mensaje poco claro.
  - Decidir: aceptar ISO de 0 bytes (generar ZSO vacío) o dar error específico. Si se acepta, el reporter divide por cero.

- [ ] **`kill_switch` con ordenación incoherente**
  - `store(Release)` + `load(Relaxed)`; usar `SeqCst` o `Relaxed` en ambos.

- [ ] **`--nohc` con nivel 12** — `src/compressor.rs:176-177`, `src/main.rs:155`
  - La fórmula da aceleración 0; LZ4 la convierte internamente en 1, pero el valor mostrado es incorrecto.
  - Arreglo: clamp a `>= 1` y ajustar la fórmula.

- [ ] **Casts `u64 as usize`** — `src/compressor.rs:28-29,78`
  - Pueden truncar en 32 bits; usar `u64`/`try_into`.

- [ ] **Detección de tipo solo por magic** — `src/main.rs:97-114`
  - Un ISO que empiece por "ZISO" se trata como ZSO.
  - Arreglo: añadir `--compress`/`--decompress` para forzar.

- [ ] **Validar `--block-size` múltiplo de 2048** — `src/args.rs:31-32`
  - Ahora acepta cualquier valor entre 2048 y 131072.

---

## P2 — Rendimiento

- [ ] **Sustituir `Mutex<Receiver>` + `recv_timeout`** — `src/compressor.rs:170-172`; `src/decompressor.rs:170-172,211`
  - Solo un worker espera a la vez y hay polling de 100/500 ms.
  - Arreglo: `crossbeam-channel` (MPMC) o `std::thread::scope`.

- [ ] **Reducir/hacer configurable la memoria de las colas**
  - Dos `sync_channel` de 32 × 2 MB ≈ 128 MB, más buffers por hilo.

- [ ] **Reutilizar buffers / reservar capacidad**
  - `out_message.data` sin `with_capacity` y `Vec` nuevos por mensaje (`src/compressor.rs:227-232`, `src/decompressor.rs:221-226`).
  - Valorar un pool de buffers.

- [ ] **`u32_to_disk_u8(&Vec<u32>)`** — `src/utils.rs:1`
  - Cambiar a `&[u32]` y `Vec::with_capacity(data.len() * 4)`.

- [ ] **Reordenación con `HashMap`** — `src/compressor.rs:415`, `src/decompressor.rs:399`
  - Los IDs son secuenciales; un ring buffer acotado es más simple y predecible.

- [ ] **Buffers de `BufReader`/`BufWriter`**
  - 8 KB para lecturas/escrituras de 2 MB aportan poco; usar `File` directo o buffers mayores.

- [ ] **Investigar la lentitud del build MUSL** (12x según el README)
  - Allocator, flags de `lzzzz` o valorar `lz4_flex`.
  - Añadir benchmarks con `criterion` en vez de números manuales.

---

## P3 — Calidad de código / arquitectura

- [ ] **Extraer código duplicado entre compresor y descompresor**
  - Reporter (~45 líneas), creación de workers, bucle de reordenación, escritura de índice.
  - Módulos propuestos: `progress.rs`, `pipeline.rs`, `index.rs`.

- [ ] **Usar `thiserror`/`anyhow`**
  - Sustituir `Result<(), String>` y `Box<dyn Error>`; mejores mensajes y exit codes.

- [ ] **Pasar un `Config` con solo los campos necesarios**
  - En vez de `Args` completo; evitar `args.input.clone()`.

- [ ] **Separar tipos de mensaje**
  - `MessageBlock` usa los mismos campos para entrada y salida; separar `InputChunk`/`OutputChunk` evita `Vec::new()` sin usar.

- [ ] **Unificar idioma de comentarios y logs**
  - Ahora mezcla español e inglés.
  - Typos: "succesfully", "Writting", "writter", "alignement", "curren", "readed", "doesn't matches", "no compressed".

- [ ] **Corregir `README.md:73,76`**
  - Tienen `******` sueltos.

- [ ] **Añadir `#[derive(Debug)]` a `MessageBlock`**
  - Y `#![deny(unsafe_code)]` (el `unsafe` está en `lzzzz`, no en el crate).

---

## P3 — Tests, CI y empaquetado

- [ ] **Añadir tests (ahora hay 0)**
  - Unitarios: `padding_calculator` para `pos_shift` 0..4, serialización del índice, parseo de cabecera, mapeo de aceleración.
  - Integración con `tempfile`: roundtrip pequeño, datos incompresibles (bug del bit 31), archivo vacío, `--hdl-fix`, `--block-size` distinto.
  - Tests `#[ignore]` con archivos sparse >2 GB/>8 GB.
  - `proptest` para roundtrip.

- [ ] **Añadir `ci.yml`**
  - `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, build; cache.
  - Ejecutar tests en el release antes de empaquetar.

- [ ] **Resolver los 9 avisos de clippy**
  - `redundant_field_names`, `unnecessary_cast`, `manual_div_ceil`.
  - `cargo clippy --fix`.

- [ ] **Completar `Cargo.toml`**
  - `rust-version`, `repository`, `readme`, `keywords`, `categories`.
  - `[profile.release]`: `lto = "thin"`, `codegen-units = 1`, `strip = true` (valorar `panic = "abort"`).
  - Añadir `rust-toolchain.toml`.

- [ ] **Revisar `.github/workflows/release.yml`**
  - Verificar que los runners `macos-26` y `macos-26-intel` existen.
  - Actualizar `softprops/action-gh-release`.
  - Fijar actions por SHA.
  - Añadir checksums SHA256.
  - Valorar firma/notarización en macOS.

- [ ] **Nuevas opciones de UX**
  - `--quiet`.
  - `--verify` (descomprimir y comparar).
  - `--check` (validar ZSO sin extraer).
  - Manejo de Ctrl+C (`ctrlc`) para borrar el `.tmp`.

---

## Orden de trabajo sugerido

1. **Hotfix P0**: máscara del índice, HDL fix, `padding_calculator`, input==output, `--threads >= 1`, padding de bloques crudos.
2. **Robustez P1**: validación de cabecera/índice, propagación de errores del writer, deadlock, archivo vacío, reporter.
3. **Tests + CI**: unitarios, integración, clippy/fmt/test en PR.
4. **Refactor/perf P2-P3**: crossbeam/scope, módulos comunes, buffers reutilizados, benchmarks.

## Criterios de aceptación globales

- [ ] `cargo fmt --check`, `cargo clippy -- -D warnings` y `cargo test` en verde.
- [ ] Roundtrip correcto para: archivo pequeño, archivo incompresible, archivo vacío, >2 GB, >8 GB.
- [ ] `--hdl-fix` produce un archivo múltiplo de 2048 y el roundtrip coincide.
- [ ] Entrada == salida falla con error claro sin destruir el archivo.
- [ ] `--threads 0` falla en la validación, no cuelga.
- [ ] Un ZSO corrupto/truncado devuelve error, no panic ni OOM.
