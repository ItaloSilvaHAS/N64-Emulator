use crate::bus::Bus;
use crate::cpu::{Cpu, ExceptionCode, StepOutcome};
use crate::rom::Rom;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

const BOOT_SOURCE_OFFSET: usize = 0x1000;
const BOOT_COPY_SIZE: usize = 0x10_0000; // 1 MB
const STEPS_PER_BATCH: u32 = 50_000;

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub running: bool,
    pub steps: u64,
    pub pc: u64,
    pub report: Vec<String>,
}

pub struct EmulatorSession {
    pub title: String,
    stop_flag: Arc<AtomicBool>,
    shared: Arc<Mutex<Snapshot>>,
    handle: Option<JoinHandle<()>>,
}

impl EmulatorSession {
    pub fn start(title: String, rom_path: &Path) -> Result<Self, String> {
        let rom = Rom::from_file(rom_path)?;
        let mut bus = Bus::new(rom);
        let cpu = hle_boot(&mut bus)?;

        let shared = Arc::new(Mutex::new(Snapshot {
            running: true,
            steps: 0,
            pc: cpu.pc,
            report: Vec::new(),
        }));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let thread_shared = Arc::clone(&shared);
        let thread_stop = Arc::clone(&stop_flag);
        let handle = thread::Builder::new()
            .name("n64-cpu".into())
            .spawn(move || run(cpu, bus, thread_stop, thread_shared))
            .map_err(|error| format!("Falha ao criar a thread da CPU: {error}"))?;

        Ok(Self {
            title,
            stop_flag,
            shared,
            handle: Some(handle),
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EmulatorSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Imita o que o PIF + IPL3 fazem no boot real (versão simplificada, "HLE").
fn hle_boot(bus: &mut Bus) -> Result<Cpu, String> {
    let entry = bus.rom.entry_point;
    let destination = (entry & 0x1FFF_FFFF) as usize;
    let available = bus.rom.data.len().saturating_sub(BOOT_SOURCE_OFFSET);
    let length = available.min(BOOT_COPY_SIZE);

    if destination
        .checked_add(length)
        .is_none_or(|end| end > bus.rdram.len())
    {
        return Err(format!(
            "Entry point 0x{entry:08X} fora da RDRAM de {} bytes",
            bus.rdram.len()
        ));
    }

    let source = &bus.rom.data[BOOT_SOURCE_OFFSET..BOOT_SOURCE_OFFSET + length];
    bus.rdram[destination..destination + length].copy_from_slice(source);

    // 0 = PAL, 1 = NTSC, 2 = MPAL (pelo código de região do header)
    let tv_type: u32 = match bus.rom.data[0x3E] {
        b'D' | b'F' | b'I' | b'P' | b'S' | b'U' | b'X' | b'Y' => 0,
        b'B' => 2,
        _ => 1,
    };

    // Variáveis globais que o sistema operacional do jogo lê no início da RAM.
    for (offset, value) in [
        (0x300u32, tv_type),   // osTvType
        (0x304, 0),            // osRomType (cartucho)
        (0x308, 0xB000_0000),  // osRomBase
        (0x30C, 0),            // osResetType (cold reset)
        (0x318, 0x0080_0000),  // osMemSize (8 MB)
    ] {
        bus.write_u32(0x8000_0000 + offset, value)
            .map_err(|error| error.to_string())?;
    }

    let mut cpu = Cpu::new(entry);
    let pc = entry as i32 as i64 as u64; // endereços KSEG0 são estendidos com sinal
    cpu.pc = pc;
    cpu.next_pc = pc.wrapping_add(4);
    cpu.cp0.status = 0x3400_0000; // CU0 | CU1 | FR, como após o PIF
    cpu.write_gpr(20, tv_type as u64); // s4 = tipo de TV
    cpu.write_gpr(29, 0xFFFF_FFFF_A400_1FF0); // sp
    cpu.write_gpr(31, 0xFFFF_FFFF_A400_1550); // ra
    Ok(cpu)
}

fn run(mut cpu: Cpu, mut bus: Bus, stop_flag: Arc<AtomicBool>, shared: Arc<Mutex<Snapshot>>) {
    let mut steps: u64 = 0;

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            publish(
                &shared,
                false,
                steps,
                cpu.pc,
                vec!["Parado pelo usuário.".to_string()],
            );
            return;
        }

        for _ in 0..STEPS_PER_BATCH {
            match cpu.step(&mut bus) {
                Ok(StepOutcome::Executed) => steps += 1,
                Ok(StepOutcome::Exception { code, vector }) => {
                    steps += 1;
                    let report = exception_report(&cpu, &bus, code, vector);
                    publish(&shared, false, steps, cpu.pc, report);
                    return;
                }
                Err(error) => {
                    let report = vec![format!("Falha do emulador: {error}")];
                    publish(&shared, false, steps, cpu.pc, report);
                    return;
                }
            }
        }

        publish(&shared, true, steps, cpu.pc, Vec::new());
    }
}

fn publish(shared: &Mutex<Snapshot>, running: bool, steps: u64, pc: u64, report: Vec<String>) {
    let mut guard = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Snapshot {
        running,
        steps,
        pc,
        report,
    };
}

fn exception_report(cpu: &Cpu, bus: &Bus, code: ExceptionCode, vector: u32) -> Vec<String> {
    let in_delay_slot = cpu.cp0.cause & (1 << 31) != 0;
    let fault_pc = if in_delay_slot {
        cpu.cp0.epc.wrapping_add(4)
    } else {
        cpu.cp0.epc
    };

    let mut lines = vec![
        format!("CPU parou na primeira exceção: {code:?}"),
        format!("PC da instrução: 0x{fault_pc:016X} (delay slot: {in_delay_slot})"),
    ];

    match bus.read_u32(fault_pc as u32) {
        Ok(word) => lines.push(format!(
            "Instrução: 0x{word:08X} (opcode 0x{:02X}, funct 0x{:02X})",
            word >> 26,
            word & 0x3F
        )),
        Err(error) => lines.push(format!("Não foi possível ler a instrução: {error}")),
    }

    lines.push(format!("BadVAddr: 0x{:016X}", cpu.cp0.bad_vaddr));
    lines.push(format!("Vetor de exceção: 0x{vector:08X}"));
    lines.push("Registradores:".to_string());
    for index in (0..32).step_by(2) {
        lines.push(format!(
            "  r{:02}=0x{:016X}  r{:02}=0x{:016X}",
            index,
            cpu.gpr[index],
            index + 1,
            cpu.gpr[index + 1]
        ));
    }
    lines
}