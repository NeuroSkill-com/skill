// SPDX-License-Identifier: GPL-3.0-only
//! Help → References: the science behind each metric (numbered, with
//! their DOI or arXiv link) and the open-source projects the app is built
//! on. The words are translated (`helpRef.titleN`, `authorsN`, `journalN`,
//! `metricsN`); what is here does not change with the language.

/// A reference: its number (`helpRef.titleN` and the rest), its DOI or
/// arXiv id (one of them), and its year.
pub struct Reference {
    pub n: u32,
    pub doi: &'static str,
    pub arxiv: &'static str,
    pub year: u32,
}

impl Reference {
    /// Where it can be read: `https://doi.org/…` or `https://arxiv.org/abs/…`.
    pub fn link(&self) -> Option<(String, String)> {
        if !self.doi.is_empty() {
            Some((format!("doi:{}", self.doi), format!("https://doi.org/{}", self.doi)))
        } else if !self.arxiv.is_empty() {
            Some((
                format!("arXiv:{}", self.arxiv),
                format!("https://arxiv.org/abs/{}", self.arxiv),
            ))
        } else {
            None
        }
    }
}

pub const REFERENCES: [Reference; 61] = [
    Reference {
        n: 1,
        doi: "10.3389/fnins.2017.00109",
        arxiv: "",
        year: 2017,
    },
    Reference {
        n: 2,
        doi: "10.1093/acprof:oso/9780195050387.001.0001",
        arxiv: "",
        year: 2006,
    },
    Reference {
        n: 3,
        doi: "10.1109/TAU.1967.1161901",
        arxiv: "",
        year: 1967,
    },
    Reference {
        n: 4,
        doi: "10.1093/acprof:oso/9780195178081.001.0001",
        arxiv: "",
        year: 2007,
    },
    Reference {
        n: 5,
        doi: "10.3389/fnhum.2017.00398",
        arxiv: "",
        year: 2017,
    },
    Reference {
        n: 6,
        doi: "10.1016/s0165-0173(98)00056-3",
        arxiv: "",
        year: 1999,
    },
    Reference {
        n: 7,
        doi: "10.1016/j.biopsycho.2004.03.002",
        arxiv: "",
        year: 2004,
    },
    Reference {
        n: 8,
        doi: "10.1109/bibm52615.2021.9669778",
        arxiv: "",
        year: 2021,
    },
    Reference {
        n: 9,
        doi: "10.5664/jcsm.26814",
        arxiv: "",
        year: 2007,
    },
    Reference {
        n: 10,
        doi: "10.1016/b978-1-4160-6645-3.00002-5",
        arxiv: "",
        year: 2011,
    },
    Reference {
        n: 11,
        doi: "10.3389/fnins.2018.00781",
        arxiv: "",
        year: 2018,
    },
    Reference {
        n: 12,
        doi: "10.1016/j.biopsycho.2009.10.008",
        arxiv: "",
        year: 2010,
    },
    Reference {
        n: 13,
        doi: "10.1016/j.biopsycho.2016.09.008",
        arxiv: "",
        year: 2016,
    },
    Reference {
        n: 14,
        doi: "10.1016/0013-4694(91)90138-t",
        arxiv: "",
        year: 1991,
    },
    Reference {
        n: 15,
        doi: "10.1016/s1388-2457(99)00141-8",
        arxiv: "",
        year: 1999,
    },
    Reference {
        n: 16,
        doi: "10.1161/01.CIR.93.5.1043",
        arxiv: "",
        year: 1996,
    },
    Reference {
        n: 17,
        doi: "10.1002/(sici)1097-0193(1999)8:4<194::aid-hbm4>3.0.co;2-c",
        arxiv: "",
        year: 1999,
    },
    Reference {
        n: 18,
        doi: "10.1038/s41593-020-00744-x",
        arxiv: "",
        year: 2020,
    },
    Reference {
        n: 19,
        doi: "10.1126/science.1128115",
        arxiv: "",
        year: 2006,
    },
    Reference {
        n: 20,
        doi: "10.1016/j.neubiorev.2011.10.002",
        arxiv: "",
        year: 2012,
    },
    Reference {
        n: 21,
        doi: "10.7551/mitpress/9609.001.0001",
        arxiv: "",
        year: 2014,
    },
    Reference {
        n: 22,
        doi: "10.21105/joss.00861",
        arxiv: "",
        year: 2018,
    },
    Reference {
        n: 24,
        doi: "10.1016/0013-4694(70)90143-4",
        arxiv: "",
        year: 1970,
    },
    Reference {
        n: 25,
        doi: "10.1103/PhysRevLett.88.174102",
        arxiv: "",
        year: 2002,
    },
    Reference {
        n: 26,
        doi: "10.1016/0167-2789(88)90081-4",
        arxiv: "",
        year: 1988,
    },
    Reference {
        n: 27,
        doi: "10.1063/1.166141",
        arxiv: "",
        year: 1995,
    },
    Reference {
        n: 28,
        doi: "10.1152/ajpheart.2000.278.6.H2039",
        arxiv: "",
        year: 2000,
    },
    Reference {
        n: 29,
        doi: "10.1097/00000542-198009001-00012",
        arxiv: "",
        year: 1980,
    },
    Reference {
        n: 31,
        doi: "10.1088/0967-3334/28/3/R01",
        arxiv: "",
        year: 2007,
    },
    Reference {
        n: 32,
        doi: "10.1088/0967-3334/37/4/610",
        arxiv: "",
        year: 2016,
    },
    Reference {
        n: 35,
        doi: "10.1016/0301-0511(95)05116-3",
        arxiv: "",
        year: 1995,
    },
    Reference {
        n: 36,
        doi: "10.1016/j.biopsycho.2009.08.010",
        arxiv: "",
        year: 2010,
    },
    Reference {
        n: 37,
        doi: "10.1017/s0048577201393095",
        arxiv: "",
        year: 2002,
    },
    Reference {
        n: 38,
        doi: "10.1016/j.neubiorev.2012.10.003",
        arxiv: "",
        year: 2014,
    },
    Reference {
        n: 39,
        doi: "10.1016/j.neubiorev.2015.09.018",
        arxiv: "",
        year: 2015,
    },
    Reference {
        n: 40,
        doi: "10.3390/s24010080",
        arxiv: "",
        year: 2023,
    },
    Reference {
        n: 41,
        doi: "10.1038/s41598-024-66228-1",
        arxiv: "",
        year: 2024,
    },
    Reference {
        n: 42,
        doi: "10.1371/journal.pone.0210145",
        arxiv: "",
        year: 2019,
    },
    Reference {
        n: 43,
        doi: "10.1109/smc.2019.8913928",
        arxiv: "",
        year: 2019,
    },
    Reference {
        n: 44,
        doi: "10.3390/s19235200",
        arxiv: "",
        year: 2019,
    },
    Reference {
        n: 45,
        doi: "10.1038/s41598-018-31472-9",
        arxiv: "",
        year: 2018,
    },
    Reference {
        n: 46,
        doi: "10.2514/6.2023-4656",
        arxiv: "",
        year: 2023,
    },
    Reference {
        n: 47,
        doi: "10.1109/bsn63547.2024.10780518",
        arxiv: "",
        year: 2024,
    },
    Reference {
        n: 48,
        doi: "10.1145/3719160.3736623",
        arxiv: "",
        year: 2025,
    },
    Reference {
        n: 49,
        doi: "",
        arxiv: "2506.08872",
        year: 2025,
    },
    Reference {
        n: 50,
        doi: "",
        arxiv: "2508.14442",
        year: 2025,
    },
    Reference {
        n: 52,
        doi: "10.1109/eusipco.2015.7362880",
        arxiv: "",
        year: 2015,
    },
    Reference {
        n: 53,
        doi: "10.3389/fnins.2021.789868",
        arxiv: "",
        year: 2021,
    },
    Reference {
        n: 54,
        doi: "10.3389/fnhum.2017.00396",
        arxiv: "",
        year: 2017,
    },
    Reference {
        n: 55,
        doi: "10.1145/2782758",
        arxiv: "",
        year: 2015,
    },
    Reference {
        n: 56,
        doi: "10.3389/fnhum.2016.00416",
        arxiv: "",
        year: 2016,
    },
    Reference {
        n: 57,
        doi: "10.1117/12.2597481",
        arxiv: "",
        year: 2021,
    },
    Reference {
        n: 58,
        doi: "10.1117/12.2566398",
        arxiv: "",
        year: 2020,
    },
    Reference {
        n: 59,
        doi: "10.1109/smc.2019.8914214",
        arxiv: "",
        year: 2019,
    },
    Reference {
        n: 60,
        doi: "10.1109/bsn63547.2024.10780485",
        arxiv: "",
        year: 2024,
    },
    Reference {
        n: 61,
        doi: "10.3357/amhp.6584.2025",
        arxiv: "",
        year: 2025,
    },
    Reference {
        n: 62,
        doi: "10.1109/embc.2019.8857177",
        arxiv: "",
        year: 2019,
    },
    Reference {
        n: 63,
        doi: "",
        arxiv: "2407.08877",
        year: 2024,
    },
    Reference {
        n: 69,
        doi: "10.1007/s10194-009-0140-4",
        arxiv: "",
        year: 2009,
    },
    Reference {
        n: 75,
        doi: "10.1126/scitranslmed.3006294",
        arxiv: "",
        year: 2013,
    },
    Reference {
        n: 76,
        doi: "10.1186/1471-2202-5-42",
        arxiv: "",
        year: 2004,
    },
];

/// An open-source project: its name, link, what it is, its language, and
/// what it does here.
pub struct Project {
    pub name: &'static str,
    pub url: &'static str,
    pub desc: &'static str,
    pub lang: &'static str,
    pub role: &'static str,
}

pub const PROJECTS: [Project; 12] = [
    Project {
        name: "zuna-rs",
        url: "https://github.com/eugenehp/zuna-rs",
        desc: "GPU-accelerated EEG neural encoder (burn + wgpu)",
        lang: "Rust",
        role: "ZUNA embedding model — converts raw EEG epochs into 128-dim vectors",
    },
    Project {
        name: "muse-rs",
        url: "https://github.com/eugenehp/muse-rs",
        desc: "Rust driver for Muse EEG headbands (BLE protocol)",
        lang: "Rust",
        role: "BLE connection, EEG/PPG/IMU streaming, control packets",
    },
    Project {
        name: "openbci",
        url: "https://crates.io/crates/openbci",
        desc: "Rust driver for OpenBCI boards — Ganglion BLE, Cyton serial/WiFi, Galea UDP",
        lang: "Rust",
        role: "OpenBCI board connection, EEG streaming (Ganglion, Cyton, Cyton+Daisy, Galea)",
    },
    Project {
        name: "fast-umap",
        url: "https://github.com/eugenehp/fast-umap",
        desc: "GPU-accelerated parametric UMAP (burn + CubeCL)",
        lang: "Rust",
        role: "3D dimensionality reduction for embedding visualisation",
    },
    Project {
        name: "gpu-fft",
        url: "https://github.com/eugenehp/gpu-fft",
        desc: "WebGPU-based batched FFT (wgpu compute shaders)",
        lang: "Rust",
        role: "Real-time EEG filtering (overlap-save) & band power analysis",
    },
    Project {
        name: "fast-hnsw",
        url: "https://github.com/nataliyakosmyna/fast-hnsw",
        desc: "Hierarchical Navigable Small World graph for ANN search",
        lang: "Rust",
        role: "Nearest-neighbour index for EEG embeddings",
    },
    Project {
        name: "cubek",
        url: "https://github.com/eugenehp/cubek",
        desc: "GPU matrix multiplication kernels (CubeCL / wgpu)",
        lang: "Rust",
        role: "Batched matmul for ZUNA encoder inference",
    },
    Project {
        name: "exg",
        url: "https://github.com/eugenehp/exg",
        desc: "EXG signal-processing toolkit (filters, features)",
        lang: "Rust",
        role: "IIR/FIR filters, artifact detection, Hjorth parameters, entropy",
    },
    Project {
        name: "burn",
        url: "https://github.com/tracel-ai/burn",
        desc: "Deep learning framework with multi-backend support",
        lang: "Rust",
        role: "Neural network runtime (wgpu backend) for ZUNA & UMAP",
    },
    Project {
        name: "threers",
        url: "https://github.com/eugenehp/threers",
        desc: "3D renderer and UI toolkit in Rust on wgpu",
        lang: "Rust",
        role: "The app's whole interface: windows, text in every script, charts",
    },
    Project {
        name: "Pocket TTS",
        url: "https://github.com/kyutai-labs/pocket-tts",
        desc: "Kyutai's small text-to-speech model (CC-BY-4.0), run as native RLX graphs (rlx-pocket-tts)",
        lang: "Rust",
        role: "Calibration voice guidance — announces each action phase, breaks, and completion via on-device English TTS",
    },
    Project {
        name: "rodio",
        url: "https://github.com/RustAudio/rodio",
        desc: "Pure-Rust audio playback library (CPAL backend)",
        lang: "Rust",
        role: "Plays synthesised TTS audio samples on the system default output device",
    },
];
