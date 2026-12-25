//! The models' GRU layers as one operation each, instead of the generic loop tract builds.
//!
//! They hold most of the weights: the low-latency model's six layers are 36 MB as `f32`, and
//! every one of them is read for each 10 ms frame. That does not fit a processor's cache, so
//! the time goes to waiting for memory. Here the weights are kept as `f16` (half the memory)
//! and turned back into `f32` as they are read. The sums stay in `f32`.
//!
//! Only used where the processor has AVX2, FMA and F16C; otherwise tract's own version runs.

use std::cell::Cell;
use std::sync::Arc;

use tract_core::internal::*;
use tract_core::ops::{einsum::EinSum, OpStateFreeze};
use tract_core::ops::scan::Scan;
use tract_core::tract_linalg::element_wise::ElementWise;
use tract_onnx::pb;

thread_local! {
    /// Set while loading a model to keep tract's own layers (for comparing the two).
    pub static KEEP_ORIGINAL: Cell<bool> = const { Cell::new(false) };
}

/// 64 bytes of weights, aligned like a cache line.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Line([u16; 32]);

/// A row-major matrix of half-precision weights.
struct Half {
    data: Vec<Line>,
    cols: usize,
}

impl Half {
    /// `None` when a row does not fill whole cache lines or a weight does not fit.
    fn new(w: &[f32], cols: usize) -> Option<Half> {
        if cols == 0 || cols % 32 != 0 || w.len() % cols != 0 || w.iter().any(|v| v.is_nan() || v.abs() > 65_000.0) {
            return None;
        }
        let mut data = vec![Line([0; 32]); w.len() / 32];
        // SAFETY: only reached when `supported()` said so (see `replace`).
        unsafe { to_half(w, &mut data) };
        Some(Half { data, cols })
    }

    /// `y += self * x`
    fn mul_add(&self, x: &[f32], y: &mut [f32]) {
        assert_eq!(x.len(), self.cols);
        assert_eq!(y.len() * self.cols, self.data.len() * 32);
        // SAFETY: sizes checked above, processor features checked when the model was built.
        unsafe { mul_add(&self.data, x, y) }
    }
}

#[cfg(target_arch = "x86_64")]
fn supported() -> bool {
    is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") && is_x86_feature_detected!("f16c")
}
#[cfg(not(target_arch = "x86_64"))]
fn supported() -> bool {
    false
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn to_half(w: &[f32], out: &mut [Line]) {
    use std::arch::x86_64::*;
    for (w, o) in w.chunks_exact(32).zip(out) {
        for k in (0..32).step_by(8) {
            let v = _mm256_cvtps_ph::<_MM_FROUND_TO_NEAREST_INT>(_mm256_loadu_ps(w.as_ptr().add(k)));
            _mm_storeu_si128(o.0.as_mut_ptr().add(k) as *mut __m128i, v);
        }
    }
}

/// How far ahead weights are asked for, in bytes. The processor does this by itself only up
/// to the end of a 4 KB page.
#[cfg(target_arch = "x86_64")]
const AHEAD: usize = 8192;

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn mul_add(w: &[Line], x: &[f32], y: &mut [f32]) {
    use std::arch::x86_64::*;
    let lines = x.len() / 32;
    for (row, y) in w.chunks_exact(lines).zip(y) {
        let mut a = [_mm256_setzero_ps(); 8];
        for (l, line) in row.iter().enumerate() {
            let (w, x) = (line.0.as_ptr(), x.as_ptr().add(l * 32));
            _mm_prefetch::<_MM_HINT_T0>((w as *const i8).wrapping_add(AHEAD));
            let half = (l & 1) * 4;
            for k in 0..4 {
                let v = _mm256_cvtph_ps(_mm_load_si128(w.add(k * 8) as *const __m128i));
                a[half + k] = _mm256_fmadd_ps(v, _mm256_loadu_ps(x.add(k * 8)), a[half + k]);
            }
        }
        for k in 0..4 {
            a[k] = _mm256_add_ps(a[k], a[k + 4]);
        }
        let s = _mm256_add_ps(_mm256_add_ps(a[0], a[1]), _mm256_add_ps(a[2], a[3]));
        let s = _mm_add_ps(_mm256_castps256_ps128(s), _mm256_extractf128_ps::<1>(s));
        let s = _mm_add_ps(s, _mm_movehl_ps(s, s));
        *y += _mm_cvtss_f32(_mm_add_ss(s, _mm_movehdup_ps(s)));
    }
}

#[cfg(not(target_arch = "x86_64"))]
unsafe fn to_half(_: &[f32], _: &mut [Line]) {}
#[cfg(not(target_arch = "x86_64"))]
unsafe fn mul_add(_: &[Line], _: &[f32], _: &mut [f32]) {}

/// The learned numbers of one layer, in ONNX's order: update, reset, new state.
struct Weights {
    w: [Half; 3],
    r: [Half; 3],
    /// Input and state bias added together, except for the new state, whose two parts are
    /// needed apart.
    bias_z: Vec<f32>,
    bias_r: Vec<f32>,
    bias_wh: Vec<f32>,
    bias_rh: Vec<f32>,
}

#[derive(Clone)]
struct Gru {
    weights: Arc<Weights>,
    size: usize,
    fact: TypedFact,
}

impl std::fmt::Debug for Gru {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Gru({})", self.size)
    }
}

impl Op for Gru {
    fn name(&self) -> Cow<str> {
        "HalfGru".into()
    }
    op_as_typed_op!();
}

impl EvalOp for Gru {
    fn is_stateless(&self) -> bool {
        false
    }
    fn state(&self, _: &mut SessionState, _: usize) -> TractResult<Option<Box<dyn OpState>>> {
        let ops = tract_core::tract_linalg::ops();
        let z = || vec![0f32; self.size];
        Ok(Some(Box::new(State {
            h: z(),
            z: z(),
            r: z(),
            n: z(),
            rh: z(),
            sigmoid: (ops.sigmoid_f32)(),
            tanh: (ops.tanh_f32)(),
        })))
    }
}

impl TypedOp for Gru {
    fn output_facts(&self, _: &[&TypedFact]) -> TractResult<TVec<TypedFact>> {
        Ok(tvec!(self.fact.clone()))
    }
    as_op!();
}

#[derive(Clone, Debug)]
struct State {
    /// What the layer remembers from frame to frame.
    h: Vec<f32>,
    z: Vec<f32>,
    r: Vec<f32>,
    n: Vec<f32>,
    rh: Vec<f32>,
    sigmoid: Box<dyn ElementWise<f32>>,
    tanh: Box<dyn ElementWise<f32>>,
}

impl OpState for State {
    fn eval(&mut self, _: &mut SessionState, op: &dyn Op, inputs: TVec<TValue>) -> TractResult<TVec<TValue>> {
        let op = op.downcast_ref::<Gru>().context("wrong operation")?;
        let k = &*op.weights;
        let x = inputs[0].as_slice::<f32>()?;
        self.z.copy_from_slice(&k.bias_z);
        k.w[0].mul_add(x, &mut self.z);
        k.r[0].mul_add(&self.h, &mut self.z);
        self.sigmoid.run(&mut self.z)?;
        self.r.copy_from_slice(&k.bias_r);
        k.w[1].mul_add(x, &mut self.r);
        k.r[1].mul_add(&self.h, &mut self.r);
        self.sigmoid.run(&mut self.r)?;
        self.rh.copy_from_slice(&k.bias_rh);
        k.r[2].mul_add(&self.h, &mut self.rh);
        self.n.copy_from_slice(&k.bias_wh);
        k.w[2].mul_add(x, &mut self.n);
        for ((n, r), rh) in self.n.iter_mut().zip(&self.r).zip(&self.rh) {
            *n += r * rh;
        }
        self.tanh.run(&mut self.n)?;
        for ((h, z), n) in self.h.iter_mut().zip(&self.z).zip(&self.n) {
            *h = (1.0 - z) * n + z * *h;
        }
        let shape = op.fact.shape.as_concrete().context("shape is not fixed")?;
        Ok(tvec!(Tensor::from_shape(shape, &self.h)?.into()))
    }
}

/// A frozen state is only ever thawed again on the thread that owns the model.
#[derive(Clone, Debug)]
struct Frozen(Vec<f32>);

impl FrozenOpState for Frozen {
    fn unfreeze(&self) -> Box<dyn OpState> {
        let ops = tract_core::tract_linalg::ops();
        let z = || vec![0f32; self.0.len()];
        Box::new(State {
            h: self.0.clone(),
            z: z(),
            r: z(),
            n: z(),
            rh: z(),
            sigmoid: (ops.sigmoid_f32)(),
            tanh: (ops.tanh_f32)(),
        })
    }
}

impl OpStateFreeze for State {
    fn freeze(&self) -> Box<dyn FrozenOpState> {
        Box::new(Frozen(self.h.clone()))
    }
}

fn floats(g: &pb::GraphProto, name: &str) -> Option<Vec<f32>> {
    // Either listed with the graph or made by a "Constant" step.
    let made = || {
        let n = g.node.iter().find(|n| n.op_type == "Constant" && n.output.iter().any(|o| o == name))?;
        n.attribute.iter().find(|a| a.name == "value")?.t.as_ref()
    };
    let t = g.initializer.iter().find(|t| t.name == name).or_else(made)?;
    if t.data_type != pb::tensor_proto::DataType::Float as i32 {
        return None;
    }
    if t.raw_data.is_empty() {
        return Some(t.float_data.clone());
    }
    Some(t.raw_data.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

fn weights(g: &pb::GraphProto, node: &pb::NodeProto) -> Option<(Weights, usize)> {
    let attr = |n: &str| node.attribute.iter().find(|a| a.name == n);
    let size = attr("hidden_size")?.i as usize;
    let plain = attr("linear_before_reset").map(|a| a.i) == Some(1)
        && attr("activations").is_none()
        && attr("clip").is_none()
        && attr("layout").map_or(true, |a| a.i == 0)
        && attr("direction").map_or(true, |a| a.s == b"forward");
    if !plain || size == 0 || node.input.len() < 4 {
        return None;
    }
    let (w, r, b) = (floats(g, &node.input[1])?, floats(g, &node.input[2])?, floats(g, &node.input[3])?);
    if w.len() % (3 * size) != 0 || r.len() != 3 * size * size || b.len() != 6 * size {
        return None;
    }
    let half = |all: &[f32], k: usize| {
        let n = all.len() / 3;
        Half::new(&all[k * n..(k + 1) * n], n / size)
    };
    let part = |k: usize| &b[k * size..(k + 1) * size];
    let sum = |a: usize, c: usize| part(a).iter().zip(part(c)).map(|(a, c)| a + c).collect::<Vec<f32>>();
    Some((
        Weights {
            w: [half(&w, 0)?, half(&w, 1)?, half(&w, 2)?],
            r: [half(&r, 0)?, half(&r, 1)?, half(&r, 2)?],
            bias_z: sum(0, 3),
            bias_r: sum(1, 4),
            bias_wh: part(2).to_vec(),
            bias_rh: part(5).to_vec(),
        },
        size,
    ))
}

/// Swap the GRU layers of a one-frame model for [`Gru`]. Returns how many were swapped; a
/// layer that does not look exactly as expected is left as it is.
pub(crate) fn replace(model: &mut TypedModel, proto: &pb::ModelProto) -> TractResult<usize> {
    let Some(graph) = proto.graph.as_ref().filter(|_| supported() && !KEEP_ORIGINAL.get()) else { return Ok(0) };
    let mut done = 0;
    for gru in graph.node.iter().filter(|n| n.op_type == "GRU") {
        let Some(scan) = model.nodes().iter().find(|n| n.name == gru.name && n.op_is::<Scan>()) else { continue };
        // tract moved the sums over the input out of its loop: their input is the layer's input.
        let Some(sum) = model
            .nodes()
            .iter()
            .find(|n| n.name.starts_with(&gru.name) && n.name.ends_with(".Xt_WzT") && n.op_is::<EinSum>())
        else {
            continue;
        };
        let Some((weights, size)) = weights(graph, gru) else { continue };
        let cols = weights.w[0].cols;
        let is = |f: &TypedFact, n: usize| {
            f.datum_type == f32::datum_type() && f.shape.as_concrete().is_some_and(|s| s.iter().product::<usize>() == n)
        };
        let mut input = None;
        for &i in &sum.inputs {
            let fact = model.outlet_fact(i)?;
            if fact.konst.is_none() && is(fact, cols) {
                input = Some(i);
            }
        }
        let used: Vec<usize> = (0..scan.outputs.len()).filter(|&k| !scan.outputs[k].successors.is_empty()
            || model.outputs.contains(&OutletId::new(scan.id, k))).collect();
        let (Some(input), [out]) = (input, &used[..]) else { continue };
        let fact = scan.outputs[*out].fact.without_value();
        if !is(&fact, size) {
            continue;
        }
        let from = OutletId::new(scan.id, *out);
        let mut patch = TypedModelPatch::default();
        let tap = patch.tap_model(model, input)?;
        let op = Gru { weights: Arc::new(weights), size, fact };
        let new = patch.wire_node(format!("{}.half", gru.name), op, &[tap])?[0];
        patch.shunt_outside(model, from, new)?;
        patch.apply(model)?;
        done += 1;
    }
    Ok(done)
}
