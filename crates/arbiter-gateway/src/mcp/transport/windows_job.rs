use std::io;
use std::mem::{size_of, size_of_val};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use anyhow::{Context, Result};
use tokio::process::Child;
use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
    },
};

pub(super) use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

/// 非继承 Job 句柄。退出进程或关闭句柄时，系统终止挂入 Job 的整棵进程树。
pub(super) struct Job(OwnedHandle);

impl Job {
    pub(super) fn new() -> Result<Self> {
        // SAFETY: 空安全属性与名称创建一个非继承、匿名的 Job。
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error()).context("创建下游 MCP 进程 Job 失败");
        }
        // SAFETY: 创建成功返回唯一拥有的非空句柄，交给 OwnedHandle 关闭。
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: Job 保持存活，设置类型及字节长度与限额结构匹配。
        if unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error()).context("设置 MCP Job 回收策略失败");
        }
        Ok(job)
    }

    pub(super) fn attach_and_resume(&self, child: &Child) -> Result<()> {
        let process = child.raw_handle().context("MCP 子进程句柄不可用")?;
        let pid = child.id().context("MCP 子进程 PID 不可用")?;
        // SAFETY: 借来的子进程句柄与自有 Job 句柄均在调用期间有效。
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) } == 0 {
            return Err(io::Error::last_os_error()).context("将下游 MCP 子进程挂入 Job 失败");
        }

        // 子进程以 CREATE_SUSPENDED 创建，初始线程在挂入 Job 前无法启动后代。
        // Tokio 保留进程句柄，通过 ToolHelp 按 PID 找回尚未运行的初始线程。
        // SAFETY: TH32CS_SNAPTHREAD 对系统线程取只读快照，第二参数必须为 0。
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error()).context("枚举 MCP 子进程线程失败");
        }
        // SAFETY: 快照创建成功返回由调用方拥有的句柄。
        let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: entry 的结构大小已按 API 要求初始化，快照句柄有效。
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: 仅为快照中的子进程线程请求恢复执行所需权限。
                let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if raw.is_null() {
                    return Err(io::Error::last_os_error()).context("打开 MCP 子进程线程失败");
                }
                // SAFETY: OpenThread 成功返回唯一拥有的非空句柄。
                let thread = unsafe { OwnedHandle::from_raw_handle(raw) };
                // SAFETY: 线程句柄具备 THREAD_SUSPEND_RESUME 权限并保持存活。
                if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    return Err(io::Error::last_os_error()).context("恢复 MCP 子进程线程失败");
                }
                return Ok(());
            }
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            // SAFETY: entry 和快照符合与 Thread32First 相同的调用要求。
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
            anyhow::bail!("未找到 MCP 子进程的初始线程");
        }
        Err(error).context("枚举 MCP 子进程线程失败")
    }
}
