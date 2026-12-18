//! Backend do Windows: a DLL "Bezra Cam" (softcam) carregada em tempo de execução.
//!
//! O app (remetente) carrega a mesma DLL que o instalador registrou; os apps de vídeo carregam a
//! DLL como filtro DirectShow e recebem os quadros por memória compartilhada.

use std::ffi::{c_int, c_void, OsStr};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, ERROR_SUCCESS, WAIT_OBJECT_0};
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWow64DirectoryW};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::registration::Scope;
use crate::{Error, Result, CLSID};

type CreateFn = unsafe extern "C" fn(c_int, c_int, f32) -> *mut c_void;
type DeleteFn = unsafe extern "C" fn(*mut c_void);
type SendFn = unsafe extern "C" fn(*mut c_void, *const c_void);
type IsConnectedFn = unsafe extern "C" fn(*mut c_void) -> bool;

pub(crate) struct SoftcamBackend {
    handle: *mut c_void,
    delete: DeleteFn,
    send: SendFn,
    is_connected: IsConnectedFn,
    frame_len: usize,
    // por último: a DLL só é descarregada depois de scDeleteCamera
    _lib: libloading::Library,
}

// O handle do softcam pode ser usado de qualquer thread (o estado é global no processo); o tipo
// não é Sync porque `send` exige &mut.
unsafe impl Send for SoftcamBackend {}

impl SoftcamBackend {
    pub(crate) fn start(dll: &Path, width: usize, height: usize, fps: f32) -> Result<Self> {
        if registered_dll(Scope::Machine).is_none() && registered_dll(Scope::User).is_none() {
            log::warn!("Bezra Cam: CLSID {CLSID} não registrado; os apps não vão enxergar a câmera");
        }
        let load_err = |e: libloading::Error| Error::DllLoad { path: dll.display().to_string(), msg: e.to_string() };
        // SAFETY: a DLL é a nossa (softcam), sem código de inicialização além do DllMain do COM.
        let lib = unsafe { libloading::Library::new(dll) }.map_err(load_err)?;
        // SAFETY: as assinaturas batem com softcam.h (__cdecl = "C" em x64).
        let (create, delete, send, is_connected) = unsafe {
            (
                *lib.get::<CreateFn>(b"scCreateCamera\0").map_err(load_err)?,
                *lib.get::<DeleteFn>(b"scDeleteCamera\0").map_err(load_err)?,
                *lib.get::<SendFn>(b"scSendFrame\0").map_err(load_err)?,
                *lib.get::<IsConnectedFn>(b"scIsConnected\0").map_err(load_err)?,
            )
        };
        let fps = if fps.is_finite() && fps > 0.0 { fps.min(240.0) } else { 0.0 };
        // SAFETY: dimensões já validadas (múltiplos de 4, até 4096).
        let handle = unsafe { create(width as c_int, height as c_int, fps) };
        if handle.is_null() {
            return Err(Error::CreateFailed(
                "a Bezra Cam já está sendo usada por outro programa (ou outra janela do Bezra Mic)".into(),
            ));
        }
        log::info!("Bezra Cam ativa: {width}×{height}, fps {fps}, DLL {}", dll.display());
        Ok(Self { handle, delete, send, is_connected, frame_len: width * height * 3, _lib: lib })
    }

    pub(crate) fn send_bgr24(&mut self, frame: &[u8]) -> Result<()> {
        if frame.len() < self.frame_len {
            return Err(Error::InvalidFrame("quadro menor que a saída".into()));
        }
        // SAFETY: o softcam lê exatamente width*height*3 bytes (BGR24 de cima para baixo).
        unsafe { (self.send)(self.handle, frame.as_ptr().cast()) };
        Ok(())
    }

    /// O softcam só aceita BGR24: sem atalho (o [`crate::Compositor`] já converte direto na
    /// tela quando o tamanho é o mesmo).
    pub(crate) fn send_direct(&mut self, _frame: &crate::Frame<'_>) -> Result<bool> {
        Ok(false)
    }

    pub(crate) fn is_connected(&self) -> bool {
        // SAFETY: handle válido até o Drop.
        unsafe { (self.is_connected)(self.handle) }
    }
}

impl Drop for SoftcamBackend {
    fn drop(&mut self) {
        // SAFETY: handle criado por scCreateCamera e ainda não apagado.
        unsafe { (self.delete)(self.handle) };
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn system_dir(wow64: bool) -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: buffer com o tamanho informado.
    let n = unsafe {
        if wow64 {
            GetSystemWow64DirectoryW(buf.as_mut_ptr(), buf.len() as u32)
        } else {
            GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32)
        }
    } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])))
}

fn read_inproc(root: HKEY, subkey: &str, flags: u32) -> Option<PathBuf> {
    let key = wide(OsStr::new(subkey));
    let mut buf = vec![0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: buffers válidos; valor padrão (nome nulo) da chave.
    let rc = unsafe {
        RegGetValueW(root, key.as_ptr(), std::ptr::null(), RRF_RT_REG_SZ | flags, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let n = (len as usize / 2).min(buf.len());
    let s = &buf[..n];
    let end = s.iter().position(|&c| c == 0).unwrap_or(n);
    let p = PathBuf::from(std::ffi::OsString::from_wide(&s[..end]));
    (!p.as_os_str().is_empty()).then_some(p)
}

/// DLL de 64 bits registrada para o CLSID da Bezra Cam no escopo pedido.
pub(crate) fn registered_dll(scope: Scope) -> Option<PathBuf> {
    let sub = format!("SOFTWARE\\Classes\\CLSID\\{CLSID}\\InprocServer32");
    match scope {
        Scope::Machine => read_inproc(HKEY_LOCAL_MACHINE, &sub, RRF_SUBKEY_WOW6464KEY),
        Scope::User => read_inproc(HKEY_CURRENT_USER, &sub, RRF_SUBKEY_WOW6464KEY),
    }
}

/// Registra só para o usuário atual, sem UAC (`regsvr32 /s /n /i:user`, ver `DllInstall` na DLL).
pub(crate) fn register_user(dll_x64: &Path, dll_x86: Option<&Path>, unregister: bool) -> Result<()> {
    let sys = system_dir(false).ok_or_else(|| Error::RegistrationFailed("pasta do sistema não encontrada".into()))?;
    let mut jobs: Vec<(PathBuf, &Path)> = vec![(sys.join("regsvr32.exe"), dll_x64)];
    if let Some(x86) = dll_x86 {
        jobs.push((system_dir(true).unwrap_or_else(|| sys.clone()).join("regsvr32.exe"), x86));
    }
    for (exe, dll) in jobs {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("/s");
        if unregister {
            cmd.arg("/u");
        }
        let status = cmd.args(["/n", "/i:user"]).arg(dll).status()?;
        if !status.success() && !unregister {
            return Err(Error::RegistrationFailed(format!(
                "regsvr32 /i:user {} terminou com {:?}",
                dll.display(),
                status.code()
            )));
        }
    }
    if !unregister && registered_dll(Scope::User).is_none() {
        return Err(Error::NotRegistered);
    }
    Ok(())
}

/// Executa `exe params` como administrador (UAC), espera e devolve o código de saída.
fn run_elevated(exe: &Path, params: &str) -> Result<u32> {
    let verb = wide(OsStr::new("runas"));
    let file = wide(exe.as_os_str());
    let params = wide(OsStr::new(params));
    // SAFETY: estrutura zerada é um valor válido; os campos usados são preenchidos abaixo.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    // SAFETY: ponteiros válidos durante a chamada.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        // SAFETY: sem pré-condições.
        let err = unsafe { GetLastError() };
        return Err(Error::RegistrationFailed(if err == ERROR_CANCELLED {
            "o pedido de permissão de administrador foi recusado".into()
        } else {
            format!("ShellExecuteEx falhou (erro {err})")
        }));
    }
    if info.hProcess.is_null() {
        return Err(Error::RegistrationFailed("processo elevado sem handle".into()));
    }
    let mut code = 1u32;
    // SAFETY: handle do processo devolvido pelo ShellExecuteEx (SEE_MASK_NOCLOSEPROCESS).
    unsafe {
        if WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0 {
            GetExitCodeProcess(info.hProcess, &mut code);
        }
        CloseHandle(info.hProcess);
    }
    Ok(code)
}

pub(crate) fn register_elevated(dll_x64: &Path, dll_x86: Option<&Path>, unregister: bool) -> Result<()> {
    let sys = system_dir(false).ok_or_else(|| Error::RegistrationFailed("pasta do sistema não encontrada".into()))?;
    let flag = if unregister { "/u /s" } else { "/s" };
    let mut jobs: Vec<(PathBuf, &Path)> = vec![(sys.join("regsvr32.exe"), dll_x64)];
    if let Some(x86) = dll_x86 {
        let wow = system_dir(true).unwrap_or_else(|| sys.clone());
        jobs.push((wow.join("regsvr32.exe"), x86));
    }
    for (_, dll) in &jobs {
        if !unregister && !dll.is_file() {
            return Err(Error::RegistrationFailed(format!("arquivo não encontrado: {}", dll.display())));
        }
    }
    let quotable = jobs.iter().all(|(_, d)| !d.to_string_lossy().contains(['"', '%']));
    if quotable && jobs.len() > 1 {
        // uma única confirmação do UAC para as duas DLLs: cmd /c ""a" /s "b" & "c" /s "d""
        let sep = if unregister { " & " } else { " && " };
        let line: Vec<String> =
            jobs.iter().map(|(exe, dll)| format!("\"{}\" {flag} \"{}\"", exe.display(), dll.display())).collect();
        let code = run_elevated(&sys.join("cmd.exe"), &format!("/d /c \"{}\"", line.join(sep)))?;
        if code != 0 {
            return Err(Error::RegistrationFailed(format!("regsvr32 terminou com código {code}")));
        }
    } else {
        for (exe, dll) in &jobs {
            if dll.to_string_lossy().contains('"') {
                return Err(Error::RegistrationFailed("caminho da DLL inválido".into()));
            }
            let code = run_elevated(exe, &format!("{flag} \"{}\"", dll.display()))?;
            if code != 0 {
                return Err(Error::RegistrationFailed(format!("regsvr32 terminou com código {code}")));
            }
        }
    }
    if !unregister && registered_dll(Scope::Machine).is_none() {
        return Err(Error::NotRegistered);
    }
    Ok(())
}
