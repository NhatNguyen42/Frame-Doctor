//! A tiny "game" whose problems are known, so that Frame Doctor's answers can be checked.
//!
//! fd-lab <mode> [--seconds N] [--fps N] [--gpu N] [--cpu MS] [--every S] [--size MB] [--adapter N]
//!
//! Modes that limit the frame rate: gpu, cpu, cpu-all, cap, vsync
//! Modes with spikes on top of a steady 100 FPS: spike-cpu, spike-gpu, spike-disk, spike-page,
//! spike-shader, spike-wait. "hog" and "hog-spike" only burn processor time in the background.

// A console program would have to tell its console about every new thread, which games never do.
#![windows_subsystem = "windows"]

mod dummy;

use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const W: u32 = 1280;
const H: u32 = 720;

struct Opt {
    mode: String,
    seconds: f64,
    fps: f64,
    gpu: u32,
    cpu_ms: f64,
    every: f64,
    size_mb: usize,
    adapter: u32,
}

fn options() -> Opt {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let get = |n: &str, d: f64| a.iter().position(|x| x == n).and_then(|i| a.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(d);
    Opt {
        mode: a.first().cloned().unwrap_or_else(|| "cap".into()),
        seconds: get("--seconds", 10.0),
        fps: get("--fps", 100.0),
        gpu: get("--gpu", 0.0) as u32,
        cpu_ms: get("--cpu", 0.0),
        every: get("--every", 2.0),
        size_mb: get("--size", 400.0) as usize,
        adapter: get("--adapter", 0.0) as u32,
    }
}

fn qpc() -> i64 {
    let mut t = 0;
    unsafe { QueryPerformanceCounter(&mut t).unwrap() };
    t
}

/// Real work the compiler cannot remove.
fn burn(ms: f64) {
    let end = Instant::now() + Duration::from_secs_f64(ms / 1000.0);
    let mut x = 1.0001f64;
    while Instant::now() < end {
        for _ in 0..200 {
            x = (x * 1.0000001 + 0.5).sqrt();
        }
    }
    std::hint::black_box(x);
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if m == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, w, l)
    }
}

fn window(full: bool, at: i32) -> HWND {
    unsafe {
        let (w, h) = if full { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) } else { (W as i32, H as i32) };
        let (x, y) = if full { (0, 0) } else { (at, 40) };
        let inst = GetModuleHandleW(None).unwrap();
        let class = w!("FdLab");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            if full { WS_EX_NOACTIVATE | WS_EX_TOPMOST } else { WS_EX_NOACTIVATE },
            class,
            w!("Frame Doctor test scene"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .unwrap();
        // Visible, but without taking the keyboard away from anyone.
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        h
    }
}

fn pump() -> bool {
    unsafe {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            if m.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    true
}

fn compile(src: &str, entry: PCSTR, target: PCSTR) -> ID3DBlob {
    unsafe {
        let mut code = None;
        let mut err = None;
        let r = D3DCompile(src.as_ptr() as *const _, src.len(), None, None, None, entry, target, 0, 0, &mut code, Some(&mut err));
        if r.is_err() {
            let e = err.unwrap();
            panic!("{}", String::from_utf8_lossy(std::slice::from_raw_parts(e.GetBufferPointer() as *const u8, e.GetBufferSize())));
        }
        code.unwrap()
    }
}

fn bytes(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

const SHADER: &str = r#"
cbuffer C : register(b0) { uint loops; float time; float2 pad; };
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(id == 2 ? 3 : -1, id == 1 ? 3 : -1, 0, 1); }
float4 ps(float4 p : SV_Position) : SV_Target {
    float x = p.x * 0.001 + time, y = p.y * 0.001;
    [loop] for (uint i = 0; i < loops; i++) { x = sin(x * 1.3 + y); y = cos(y * 1.7 - x); }
    return float4(0.5 + 0.2 * x, 0.4 + 0.2 * y, 0.5, 1);
}"#;

trait Scene {
    fn draw(&mut self, loops: u32, time: f32);
    fn present(&mut self, sync: u32);
}

struct Dx11 {
    size: (u32, u32),
    ctx: ID3D11DeviceContext,
    chain: IDXGISwapChain3,
    rtv: ID3D11RenderTargetView,
    cb: ID3D11Buffer,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
}

fn adapter(n: u32) -> IDXGIAdapter1 {
    unsafe {
        let f: IDXGIFactory6 = CreateDXGIFactory1().unwrap();
        f.EnumAdapterByGpuPreference(n, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).unwrap()
    }
}

fn chain_desc() -> DXGI_SWAP_CHAIN_DESC1 {
    DXGI_SWAP_CHAIN_DESC1 {
        // 0 = as large as the window.
        Width: 0,
        Height: 0,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 3,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
        ..Default::default()
    }
}

fn size(chain: &IDXGISwapChain3) -> (u32, u32) {
    let d = unsafe { chain.GetDesc1().unwrap() };
    (d.Width, d.Height)
}

impl Dx11 {
    fn new(hwnd: HWND, n: u32) -> Dx11 {
        unsafe {
            let a = adapter(n);
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(&a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).unwrap();
            let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
            let f: IDXGIFactory2 = a.GetParent().unwrap();
            let chain: IDXGISwapChain3 = f.CreateSwapChainForHwnd(&dev, hwnd, &chain_desc(), None, None).unwrap().cast().unwrap();
            let back: ID3D11Texture2D = chain.GetBuffer(0).unwrap();
            let mut rtv = None;
            dev.CreateRenderTargetView(&back, None, Some(&mut rtv)).unwrap();
            let mut cb = None;
            let bd = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            dev.CreateBuffer(&bd, None, Some(&mut cb)).unwrap();
            let (mut vs, mut ps) = (None, None);
            dev.CreateVertexShader(bytes(&compile(SHADER, s!("vs"), s!("vs_5_0"))), None, Some(&mut vs)).unwrap();
            dev.CreatePixelShader(bytes(&compile(SHADER, s!("ps"), s!("ps_5_0"))), None, Some(&mut ps)).unwrap();
            Dx11 { size: size(&chain), ctx, chain, rtv: rtv.unwrap(), cb: cb.unwrap(), vs: vs.unwrap(), ps: ps.unwrap() }
        }
    }
}

impl Scene for Dx11 {
    fn draw(&mut self, loops: u32, time: f32) {
        unsafe {
            let c = [loops, time.to_bits(), 0, 0];
            self.ctx.UpdateSubresource(&self.cb, 0, None, c.as_ptr() as *const _, 0, 0);
            self.ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: self.size.0 as f32, Height: self.size.1 as f32, MaxDepth: 1.0, ..Default::default() }]));
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps, None);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            self.ctx.Draw(3, 0);
        }
    }
    fn present(&mut self, sync: u32) {
        unsafe {
            let flags = if sync == 0 { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) };
            let _ = self.chain.Present(sync, flags);
        }
    }
}

struct Dx12 {
    size: (u32, u32),
    dev: ID3D12Device,
    queue: ID3D12CommandQueue,
    chain: IDXGISwapChain3,
    list: ID3D12GraphicsCommandList,
    allocs: Vec<ID3D12CommandAllocator>,
    heap: ID3D12DescriptorHeap,
    step: usize,
    targets: Vec<ID3D12Resource>,
    fence: ID3D12Fence,
    values: [u64; 3],
    next: u64,
    event: HANDLE,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

fn pso(dev: &ID3D12Device, root: &ID3D12RootSignature, src: &str) -> ID3D12PipelineState {
    let (vs, ps) = (compile(src, s!("vs"), s!("vs_5_0")), compile(src, s!("ps"), s!("ps_5_0")));
    make_pso(dev, root, &vs, &ps)
}

fn make_pso(dev: &ID3D12Device, root: &ID3D12RootSignature, vs: &ID3DBlob, ps: &ID3DBlob) -> ID3D12PipelineState {
    unsafe {
        let code = |b: &ID3DBlob| D3D12_SHADER_BYTECODE { pShaderBytecode: b.GetBufferPointer(), BytecodeLength: b.GetBufferSize() };
        let mut d = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
            VS: code(vs),
            PS: code(ps),
            SampleMask: u32::MAX,
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        d.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
        d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        let p = dev.CreateGraphicsPipelineState(&d).unwrap();
        std::mem::ManuallyDrop::drop(&mut d.pRootSignature);
        p
    }
}

impl Dx12 {
    fn new(hwnd: HWND, n: u32) -> Dx12 {
        unsafe {
            let a = adapter(n);
            let mut dev: Option<ID3D12Device> = None;
            D3D12CreateDevice(&a, D3D_FEATURE_LEVEL_11_0, &mut dev).unwrap();
            let dev = dev.unwrap();
            let queue: ID3D12CommandQueue = dev.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
            let f: IDXGIFactory2 = a.GetParent().unwrap();
            let chain: IDXGISwapChain3 = f.CreateSwapChainForHwnd(&queue, hwnd, &chain_desc(), None, None).unwrap().cast().unwrap();
            let heap: ID3D12DescriptorHeap = dev.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 3, ..Default::default() }).unwrap();
            let step = dev.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let mut targets = Vec::new();
            for i in 0..3 {
                let r: ID3D12Resource = chain.GetBuffer(i).unwrap();
                let mut h = heap.GetCPUDescriptorHandleForHeapStart();
                h.ptr += step * i as usize;
                dev.CreateRenderTargetView(&r, None, h);
                targets.push(r);
            }
            let allocs: Vec<ID3D12CommandAllocator> = (0..3).map(|_| dev.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap()).collect();
            let list: ID3D12GraphicsCommandList = dev.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocs[0], None).unwrap();
            list.Close().unwrap();
            let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let param = D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 4 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            };
            let rd = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 1, pParameters: &param, ..Default::default() };
            let mut blob = None;
            D3D12SerializeRootSignature(&rd, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
            let root: ID3D12RootSignature = dev.CreateRootSignature(0, bytes(&blob.unwrap())).unwrap();
            let pso = pso(&dev, &root, SHADER);
            Dx12 { size: size(&chain), dev, queue, chain, list, allocs, heap, step, targets, fence, values: [0; 3], next: 1, event: CreateEventW(None, false, false, None).unwrap(), root, pso }
        }
    }
}

impl Scene for Dx12 {
    fn draw(&mut self, loops: u32, time: f32) {
        unsafe {
            let i = self.chain.GetCurrentBackBufferIndex() as usize;
            if self.fence.GetCompletedValue() < self.values[i] {
                self.fence.SetEventOnCompletion(self.values[i], self.event).unwrap();
                WaitForSingleObject(self.event, INFINITE);
            }
            self.allocs[i].Reset().unwrap();
            self.list.Reset(&self.allocs[i], &self.pso).unwrap();
            let barrier = |a, b| {
                let mut x = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, ..Default::default() };
                x.Anonymous.Transition = std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(self.targets[i].clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: a,
                    StateAfter: b,
                });
                self.list.ResourceBarrier(&[x.clone()]);
                let mut t = std::mem::ManuallyDrop::take(&mut x.Anonymous.Transition);
                std::mem::ManuallyDrop::drop(&mut t.pResource);
            };
            barrier(D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET);
            let mut h = self.heap.GetCPUDescriptorHandleForHeapStart();
            h.ptr += self.step * i;
            self.list.OMSetRenderTargets(1, Some(&h), false, None);
            self.list.SetGraphicsRootSignature(&self.root);
            let c = [loops, time.to_bits(), 0, 0];
            self.list.SetGraphicsRoot32BitConstants(0, 4, c.as_ptr() as *const _, 0);
            self.list.RSSetViewports(&[D3D12_VIEWPORT { Width: self.size.0 as f32, Height: self.size.1 as f32, MaxDepth: 1.0, ..Default::default() }]);
            self.list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: self.size.0 as i32, bottom: self.size.1 as i32 }]);
            self.list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.list.DrawInstanced(3, 1, 0, 0);
            barrier(D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT);
            self.list.Close().unwrap();
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
            self.queue.Signal(&self.fence, self.next).unwrap();
            self.values[i] = self.next;
            self.next += 1;
        }
    }
    fn present(&mut self, sync: u32) {
        unsafe {
            let flags = if sync == 0 { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) };
            let _ = self.chain.Present(sync, flags);
        }
    }
}

/// A file on disk to read back without Windows' file cache helping.
struct TestFile {
    path: std::path::PathBuf,
    size: usize,
}

impl TestFile {
    fn new(mb: usize) -> TestFile {
        let path = std::env::current_exe().unwrap().with_file_name("fd-lab-data.bin");
        let size = mb << 20;
        if std::fs::metadata(&path).map_or(true, |m| m.len() != size as u64) {
            let mut seed = 88172645463325252u64;
            let data: Vec<u64> = (0..size / 8).map(|_| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed }).collect();
            std::fs::write(&path, unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, size) }).unwrap();
        }
        TestFile { path, size }
    }

    fn open(&self, flags: FILE_FLAGS_AND_ATTRIBUTES) -> HANDLE {
        unsafe { CreateFileW(&HSTRING::from(self.path.as_path()), FILE_GENERIC_READ.0, FILE_SHARE_READ, None, OPEN_EXISTING, flags, None).unwrap() }
    }

    /// Reads all of it straight from the disk.
    fn read_uncached(&self) {
        unsafe {
            let h = self.open(FILE_FLAG_NO_BUFFERING);
            let len = 1 << 20;
            let p = VirtualAlloc(None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            let buf = std::slice::from_raw_parts_mut(p as *mut u8, len);
            for _ in 0..self.size / len {
                let mut n = 0;
                ReadFile(h, Some(buf), Some(&mut n), None).unwrap();
            }
            VirtualFree(p, 0, MEM_RELEASE).unwrap();
            let _ = CloseHandle(h);
        }
    }
}

/// Memory that is not in RAM when the "game" needs it, so Windows has to fetch it from disk.
struct ColdMemory {
    view: *const u8,
    size: usize,
    at: usize,
}

impl ColdMemory {
    fn new(f: &TestFile) -> ColdMemory {
        unsafe {
            // Opening without buffering drops the file from the cache first.
            let h = f.open(FILE_FLAG_NO_BUFFERING);
            let _ = CloseHandle(h);
            let h = f.open(FILE_FLAG_RANDOM_ACCESS);
            let m = CreateFileMappingW(h, None, PAGE_READONLY, 0, 0, None).unwrap();
            let v = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
            ColdMemory { view: v.Value as *const u8, size: f.size, at: 0 }
        }
    }

    /// Touches pages far apart until `ms` have passed.
    fn touch(&mut self, ms: f64) -> usize {
        let t = Instant::now();
        let mut n = 0;
        let mut sum = 0u64;
        while t.elapsed().as_secs_f64() * 1000.0 < ms && self.at + 4096 < self.size {
            sum += unsafe { std::ptr::read_volatile(self.view.add(self.at)) } as u64;
            self.at += 64 * 1024 + 4096;
            n += 1;
        }
        std::hint::black_box(sum);
        n
    }
}

fn hog(o: &Opt, bursts: bool) {
    let n = std::thread::available_parallelism().unwrap().get();
    let end = Instant::now() + Duration::from_secs_f64(o.seconds);
    println!("hog on {n} threads for {} s", o.seconds);
    if bursts {
        // Above normal, like a badly behaved background program.
        unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS).unwrap() };
    }
    let start = Instant::now();
    let hs: Vec<_> = (0..n * if bursts { 2 } else { 1 })
        .map(|_| {
            let every = o.every;
            let ms = if o.cpu_ms > 0.0 { o.cpu_ms } else { 100.0 };
            std::thread::spawn(move || {
                let mut k = 1;
                while Instant::now() < end {
                    if bursts {
                        let at = start + Duration::from_secs_f64(every * k as f64);
                        k += 1;
                        std::thread::sleep(at.saturating_duration_since(Instant::now()));
                        if Instant::now() < end {
                            burn(ms);
                        }
                    } else {
                        burn(50.0);
                    }
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "dummy") {
        return dummy::run(args.get(2).map_or("normal", |a| a));
    }
    let o = options();
    if o.mode == "hog" || o.mode == "hog-spike" {
        return hog(&o, o.mode == "hog-spike");
    }
    println!("pid {}", std::process::id());
    // "--full" covers the main screen, like a borderless game does.
    // "--at 1330" moves the window to the right.
    let at = std::env::args().skip_while(|a| a != "--at").nth(1).and_then(|a| a.parse().ok()).unwrap_or(40);
    let hwnd = window(std::env::args().any(|a| a == "--full"), at);
    let dx12 = o.mode == "spike-shader" || std::env::args().any(|a| a == "--dx12");
    let mut d12 = dx12.then(|| Dx12::new(hwnd, o.adapter));
    let mut d11 = (!dx12).then(|| Dx11::new(hwnd, o.adapter));

    let file = matches!(o.mode.as_str(), "spike-disk" | "spike-page").then(|| TestFile::new(if o.mode == "spike-page" { 1024 } else { o.size_mb }));
    let mut cold = (o.mode == "spike-page").then(|| ColdMemory::new(file.as_ref().unwrap()));

    let light = 20;
    let mut capped = true;
    let (mut loops, mut cpu, mut sync) = (light.max(o.gpu), o.cpu_ms, 0);
    match o.mode.as_str() {
        "gpu" => {
            capped = false;
            loops = o.gpu.max(3000);
        }
        "cpu" => {
            capped = false;
            cpu = cpu.max(8.0);
        }
        "cpu-all" => capped = false,
        "vsync" => {
            capped = false;
            sync = 1;
        }
        _ => {}
    }

    // The game in front gets a head start from Windows. This window never comes to the front, so ask for it.
    if !std::env::args().any(|a| a == "--low") {
        unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS).unwrap() };
    }
    // Every card is different: find out how much work makes a frame of the wanted length.
    let want_ms = if o.gpu == 0 { 12.0 } else { 0.0 };
    let mut tuned = !(o.mode == "gpu" || o.mode == "spike-gpu") || want_ms == 0.0;
    let mut heavy = if o.gpu > 0 { o.gpu } else { 30_000 };

    // Helper threads for "cpu-all": every frame waits for all of them, like a job system.
    let workers = (o.mode == "cpu-all").then(|| std::thread::available_parallelism().unwrap().get());

    let period = Duration::from_secs_f64(1.0 / o.fps);
    if !tuned {
        let mut l = 3000u32;
        for _ in 0..40 {
            let t = Instant::now();
            const N: u32 = 6;
            for _ in 0..N {
                if let Some(d) = d11.as_mut() {
                    d.draw(l, 0.0);
                    d.present(0);
                }
                if let Some(d) = d12.as_mut() {
                    d.draw(l, 0.0);
                    d.present(0);
                }
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / N as f64;
            pump();
            if ms > want_ms * 0.85 && ms < want_ms * 1.2 {
                break;
            }
            l = (l as f64 * (want_ms / ms.max(0.05)).clamp(0.3, 3.0)).min(3e6) as u32;
        }
        println!("{l} loops make a frame of about {want_ms} ms");
        if o.mode == "gpu" {
            loops = l;
        } else {
            heavy = l * 7;
        }
        tuned = true;
    }
    let _ = tuned;
    let start = Instant::now();
    let mut next = Instant::now();
    let mut next_event = start + Duration::from_secs_f64(o.every);
    let mut n = 0u64;
    let mut seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u32;
    let mut events = 0;
    while start.elapsed().as_secs_f64() < o.seconds && pump() {
        let mut this = loops;
        if Instant::now() >= next_event && o.mode.starts_with("spike-") {
            next_event += Duration::from_secs_f64(o.every);
            events += 1;
            let q = qpc();
            let t = Instant::now();
            match o.mode.as_str() {
                "spike-cpu" => burn(80.0),
                "spike-wait" => {
                    // Another thread holds a lock while it does something slow that uses no processor.
                    let h = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(80)));
                    h.join().unwrap();
                }
                "spike-gpu" => this = heavy,
                "spike-disk" => file.as_ref().unwrap().read_uncached(),
                "spike-page" => {
                    let n = cold.as_mut().unwrap().touch(80.0);
                    unsafe { let _ = EmptyWorkingSet(GetCurrentProcess()); }
                    println!("  touched {n} cold pages");
                }
                "spike-shader" => {
                    let d = d12.as_ref().unwrap();
                    // A handful of shaders nobody has seen before, so no cache can help.
                    for _ in 0..4 {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        let body: String = (0..60).map(|i| format!("x = sin(x * {}.{} + y) + cos(y * {}.{});\n", i + 1, seed % 9973 + i, i + 2, seed % 7919 + i)).collect();
                        let src = SHADER.replace("return float4(0.5", &format!("{body} return float4(0.5"));
                        let (vs, ps) = (compile(&src, s!("vs"), s!("vs_5_0")), compile(&src, s!("ps"), s!("ps_5_0")));
                        drop(make_pso(&d.dev, &d.root, &vs, &ps));
                    }
                }
                m => panic!("unknown mode {m}"),
            }
            println!("planted {} at {q} for {:.1} ms", o.mode, t.elapsed().as_secs_f64() * 1000.0);
        }
        if cpu > 0.0 {
            burn(cpu);
        }
        if let Some(w) = workers {
            std::thread::scope(|s| {
                for _ in 0..w - 1 {
                    s.spawn(|| burn(8.0));
                }
                burn(8.0);
            });
        }
        let time = start.elapsed().as_secs_f32();
        if let Some(d) = d11.as_mut() {
            d.draw(this, time);
        }
        if let Some(d) = d12.as_mut() {
            d.draw(this, time);
        }
        if capped {
            // A frame limiter: sleep most of the way, then wait the last bit exactly.
            next += period;
            let now = Instant::now();
            if next < now {
                next = now;
            }
            let left = next - now;
            if left > Duration::from_micros(1500) {
                std::thread::sleep(left - Duration::from_micros(1500));
            }
            while Instant::now() < next {
                std::hint::spin_loop();
            }
        }
        if let Some(d) = d11.as_mut() {
            d.present(sync);
        }
        if let Some(d) = d12.as_mut() {
            d.present(sync);
        }
        n += 1;
    }
    let s = start.elapsed().as_secs_f64();
    println!("{n} frames in {s:.1} s = {:.1} FPS, {events} problems planted", n as f64 / s);
}
