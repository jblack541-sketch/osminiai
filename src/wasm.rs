use crate::config::WasmLimits;
use crate::error::{OsMiniError, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wasmi::{
    Config, Engine, Linker, Module, ResumableCall, Store, StoreLimits, StoreLimitsBuilder, Val,
    ValType,
};
use wasmi_wasi::sync::{add_to_linker, ambient_authority, Dir, WasiCtxBuilder};
use wasmi_wasi::wasi_common::pipe::{ReadPipe, WritePipe};
use wasmi_wasi::WasiCtx;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WasmResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub fuel_consumed: u64,
    pub duration_ms: u64,
    pub result: Option<String>,
}

struct HostState {
    wasi: WasiCtx,
    limits: StoreLimits,
}

#[derive(Clone)]
pub struct WasmEngine {
    inner: Arc<WasmInner>,
}

struct WasmInner {
    engine: Engine,
    cache: Mutex<HashMap<String, Module>>,
}

impl WasmEngine {
    pub fn new() -> Result<Self> {
        let mut config = Config::default();
        config.consume_fuel(true);
        Ok(Self {
            inner: Arc::new(WasmInner {
                engine: Engine::new(&config),
                cache: Mutex::new(HashMap::new()),
            }),
        })
    }

    pub fn clear_module_cache(&self) {
        self.inner.cache.lock().clear();
    }

    pub fn cached_modules(&self) -> usize {
        self.inner.cache.lock().len()
    }

    fn module_for(&self, wasm: &[u8]) -> Result<Module> {
        let key = hex::encode(Sha256::digest(wasm));
        if let Some(module) = self.inner.cache.lock().get(&key) {
            return Ok(module.clone());
        }
        let module = Module::new(&self.inner.engine, wasm)?;
        self.inner.cache.lock().insert(key, module.clone());
        Ok(module)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        wasm: &[u8],
        workspace: &Path,
        args: &[String],
        stdin: &[u8],
        limits: &WasmLimits,
        func: Option<&str>,
        func_args: &[i32],
    ) -> Result<WasmResult> {
        let started = Instant::now();
        let timeout = Duration::from_millis(limits.timeout_ms.max(1));
        let module = self.module_for(wasm)?;

        let stdout = WritePipe::new_in_memory();
        let stderr = WritePipe::new_in_memory();
        let dir = Dir::open_ambient_dir(workspace, ambient_authority())
            .map_err(|e| OsMiniError::Wasm(format!("preopen workspace: {e}")))?;

        let mut builder = WasiCtxBuilder::new();
        builder.stdin(Box::new(ReadPipe::from(stdin.to_vec())));
        builder.stdout(Box::new(stdout.clone()));
        builder.stderr(Box::new(stderr.clone()));
        builder
            .arg("osminiai-wasm")
            .map_err(|e| OsMiniError::Wasm(e.to_string()))?;
        for arg in args {
            builder
                .arg(arg)
                .map_err(|e| OsMiniError::Wasm(e.to_string()))?;
        }
        builder
            .preopened_dir(dir, ".")
            .map_err(|e| OsMiniError::Wasm(e.to_string()))?;
        let wasi = builder.build();
        let store_limits = StoreLimitsBuilder::new()
            .memory_size(limits.memory_bytes)
            .instances(1)
            .memories(4)
            .tables(16)
            .build();

        let mut store = Store::new(
            &self.inner.engine,
            HostState {
                wasi,
                limits: store_limits,
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_fuel(limits.fuel)?;

        let mut linker = <Linker<HostState>>::new(&self.inner.engine);
        add_to_linker(&mut linker, |state: &mut HostState| &mut state.wasi)
            .map_err(|e| OsMiniError::Wasm(e.to_string()))?;

        let instance = linker.instantiate_and_start(&mut store, &module)?;
        let export = func.unwrap_or_else(|| {
            if instance.get_func(&store, "_start").is_some() {
                "_start"
            } else if instance.get_func(&store, "run").is_some() {
                "run"
            } else {
                "main"
            }
        });

        let exit_code = 0;
        let result_text;
        if instance.get_func(&store, export).is_some() {
            match call_with_limits(
                &instance,
                &mut store,
                export,
                func_args,
                started,
                timeout,
                limits.fuel,
            ) {
                Ok(text) => result_text = text,
                Err(err) => {
                    if let OsMiniError::Wasm(_) | OsMiniError::OutOfFuel | OsMiniError::Timeout(_) =
                        err
                    {
                        // Capture stdio even on trap, then return the error after assembling output.
                        let duration_ms = started.elapsed().as_millis() as u64;
                        let remaining = store.get_fuel().unwrap_or(0);
                        drop(store);
                        let stdout_bytes = take_pipe(stdout, limits.stdout_limit);
                        let stderr_bytes = take_pipe(stderr, limits.stdout_limit);
                        if matches!(err, OsMiniError::OutOfFuel | OsMiniError::Timeout(_)) {
                            return Err(err);
                        }
                        return Ok(WasmResult {
                            stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
                            stderr: format!("{}{}", String::from_utf8_lossy(&stderr_bytes), err),
                            exit_code: 1,
                            fuel_consumed: limits.fuel.saturating_sub(remaining),
                            duration_ms,
                            result: None,
                        });
                    }
                    return Err(err);
                }
            }
        } else {
            return Err(OsMiniError::Wasm(format!(
                "module does not export '{export}', '_start', 'run', or 'main'"
            )));
        }

        let remaining = store.get_fuel().unwrap_or(0);
        drop(store);
        let stdout_bytes = take_pipe(stdout, limits.stdout_limit);
        let stderr_bytes = take_pipe(stderr, limits.stdout_limit);
        Ok(WasmResult {
            stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
            exit_code,
            fuel_consumed: limits.fuel.saturating_sub(remaining),
            duration_ms: started.elapsed().as_millis() as u64,
            result: result_text,
        })
    }
}

fn call_with_limits(
    instance: &wasmi::Instance,
    store: &mut Store<HostState>,
    export: &str,
    func_args: &[i32],
    started: Instant,
    timeout: Duration,
    total_fuel: u64,
) -> Result<Option<String>> {
    let func = instance
        .get_func(&store, export)
        .ok_or_else(|| OsMiniError::Wasm(format!("missing export {export}")))?;
    let ty = func.ty(&store);
    let params: Vec<wasmi::Val> = if ty.params().is_empty() {
        Vec::new()
    } else if ty.params().len() == func_args.len()
        && ty.params().iter().all(|p| matches!(p, ValType::I32))
    {
        func_args.iter().copied().map(Val::I32).collect()
    } else if ty.params().is_empty() {
        Vec::new()
    } else {
        return Err(OsMiniError::Invalid(format!(
            "export {export} expects {} params",
            ty.params().len()
        )));
    };

    let chunk = (total_fuel / 20).max(10_000).min(total_fuel.max(1));
    store.set_fuel(chunk.min(store.get_fuel().unwrap_or(chunk)))?;
    let mut remaining_budget = total_fuel;

    let mut results = vec![Val::I32(0); ty.results().len()];
    let mut resumable = match func.call_resumable(&mut *store, &params, &mut results) {
        Ok(call) => call,
        Err(err) => return map_wasm_error(err),
    };
    loop {
        if started.elapsed() > timeout {
            return Err(OsMiniError::Timeout(timeout.as_millis() as u64));
        }
        match resumable {
            ResumableCall::Finished => break,
            ResumableCall::HostTrap(trap) => {
                let err = trap.host_error();
                if let Some(code) = err.i32_exit_status() {
                    if code == 0 {
                        return Ok(None);
                    }
                    return Err(OsMiniError::Wasm(format!("wasm exited with status {code}")));
                }
                return Err(OsMiniError::Wasm(err.to_string()));
            }
            ResumableCall::OutOfFuel(out) => {
                let leftover = store.get_fuel().unwrap_or(0);
                let used = chunk.saturating_sub(leftover);
                remaining_budget = remaining_budget.saturating_sub(used.max(1));
                if remaining_budget == 0 {
                    return Err(OsMiniError::OutOfFuel);
                }
                if started.elapsed() > timeout {
                    return Err(OsMiniError::Timeout(timeout.as_millis() as u64));
                }
                let next = chunk.min(remaining_budget);
                store.set_fuel(next)?;
                resumable = match out.resume(&mut *store, &mut results) {
                    Ok(call) => call,
                    Err(err) => return map_wasm_error(err),
                };
            }
        }
    }

    if results.is_empty() {
        Ok(None)
    } else {
        Ok(Some(
            results
                .iter()
                .map(|v| format!("{v:?}"))
                .collect::<Vec<_>>()
                .join(","),
        ))
    }
}

fn map_wasm_error(err: wasmi::Error) -> Result<Option<String>> {
    if let Some(code) = err.i32_exit_status() {
        if code == 0 {
            return Ok(None);
        }
        return Err(OsMiniError::Wasm(format!("wasm exited with status {code}")));
    }
    Err(err.into())
}

fn take_pipe(pipe: WritePipe<std::io::Cursor<Vec<u8>>>, limit: usize) -> Vec<u8> {
    match pipe.try_into_inner() {
        Ok(cursor) => {
            let mut data = cursor.into_inner();
            if data.len() > limit {
                data.truncate(limit);
            }
            data
        }
        Err(_) => Vec::new(),
    }
}

/// Tiny add module used by the demo and tests.
pub fn demo_add_wat() -> &'static str {
    r#"
    (module
      (func (export "add") (param i32 i32) (result i32)
        local.get 0
        local.get 1
        i32.add))
    "#
}

pub fn demo_hello_wat() -> &'static str {
    r#"
    (module
      (import "wasi_snapshot_preview1" "fd_write" (func $fd_write (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 8) "hello from osminiai wasm\n")
      (func (export "_start")
        (i32.store (i32.const 0) (i32.const 8))
        (i32.store (i32.const 4) (i32.const 25))
        (drop (call $fd_write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 20)))))
    "#
}

pub fn infinite_loop_wat() -> &'static str {
    r#"(module (func (export "loop") (loop br 0)))"#
}

/// Iterative Fibonacci used by the benchmark suite.
pub fn bench_fib_wat() -> &'static str {
    r#"
    (module
      (func (export "fib") (param $n i32) (result i32)
        (local $i i32)
        (local $a i32)
        (local $b i32)
        (local $t i32)
        (local.set $a (i32.const 0))
        (local.set $b (i32.const 1))
        (local.set $i (i32.const 0))
        (block $done
          (loop $loop
            (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
            (local.set $t (i32.add (local.get $a) (local.get $b)))
            (local.set $a (local.get $b))
            (local.set $b (local.get $t))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br $loop)))
        (local.get $a)))
    "#
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WasmLimits;
    use tempfile::tempdir;

    #[test]
    fn runs_add_module() {
        let engine = WasmEngine::new().unwrap();
        let dir = tempdir().unwrap();
        let result = engine
            .run(
                demo_add_wat().as_bytes(),
                dir.path(),
                &[],
                &[],
                &WasmLimits::default(),
                Some("add"),
                &[20, 22],
            )
            .unwrap();
        assert_eq!(result.result.as_deref(), Some("I32(42)"));
        assert!(result.duration_ms < 1000);
    }

    #[test]
    fn runs_wasi_hello() {
        let engine = WasmEngine::new().unwrap();
        let dir = tempdir().unwrap();
        let result = engine
            .run(
                demo_hello_wat().as_bytes(),
                dir.path(),
                &[],
                &[],
                &WasmLimits::default(),
                None,
                &[],
            )
            .unwrap();
        assert!(result.stdout.contains("hello from osminiai wasm"));
    }

    #[test]
    fn fuel_limit_stops_infinite_loop() {
        let engine = WasmEngine::new().unwrap();
        let dir = tempdir().unwrap();
        let limits = WasmLimits {
            fuel: 20_000,
            timeout_ms: 2_000,
            ..WasmLimits::default()
        };
        let err = engine
            .run(
                infinite_loop_wat().as_bytes(),
                dir.path(),
                &[],
                &[],
                &limits,
                Some("loop"),
                &[],
            )
            .unwrap_err();
        assert!(matches!(
            err,
            OsMiniError::OutOfFuel | OsMiniError::Timeout(_)
        ));
    }

    #[test]
    fn caches_compiled_modules_for_warm_calls() {
        let engine = WasmEngine::new().unwrap();
        let dir = tempdir().unwrap();
        let first = engine
            .run(
                bench_fib_wat().as_bytes(),
                dir.path(),
                &[],
                &[],
                &WasmLimits::default(),
                Some("fib"),
                &[10],
            )
            .unwrap();
        assert_eq!(first.result.as_deref(), Some("I32(55)"));
        assert_eq!(engine.cached_modules(), 1);
        let second = engine
            .run(
                bench_fib_wat().as_bytes(),
                dir.path(),
                &[],
                &[],
                &WasmLimits::default(),
                Some("fib"),
                &[10],
            )
            .unwrap();
        assert_eq!(second.result.as_deref(), Some("I32(55)"));
        engine.clear_module_cache();
        assert_eq!(engine.cached_modules(), 0);
    }

    #[test]
    fn timeout_stops_infinite_loop() {
        let engine = WasmEngine::new().unwrap();
        let dir = tempdir().unwrap();
        let limits = WasmLimits {
            fuel: 5_000_000_000,
            timeout_ms: 50,
            ..WasmLimits::default()
        };
        let err = engine
            .run(
                infinite_loop_wat().as_bytes(),
                dir.path(),
                &[],
                &[],
                &limits,
                Some("loop"),
                &[],
            )
            .unwrap_err();
        assert!(matches!(
            err,
            OsMiniError::Timeout(_) | OsMiniError::OutOfFuel
        ));
    }
}
