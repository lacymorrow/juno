//! Convolution building blocks for model implementations.
//!
//! Provides Conv1d, ConvTranspose1d, and related utilities used by
//! Kokoro's ISTFTNet decoder and text encoder.

use super::cpu;
use candle_core::{Module, Result, Tensor};
use candle_nn::VarBuilder;

fn scalar_like(tensor: &Tensor, value: f32) -> Result<Tensor> {
    Tensor::new(value, tensor.device())?.to_dtype(tensor.dtype())
}

/// 1D convolution layer.
pub struct Conv1d {
    /// `None` once `cpu_matrix` holds the weights: see `weight()`.
    weight: Option<Tensor>,
    bias: Option<Tensor>,
    stride: usize,
    padding: usize,
    dilation: usize,
    groups: usize,
    kernel: usize,
    /// JUNO PATCH (LAC-9077): weight and bias as one matrix, for the CPU path.
    /// When this is set it is the only copy of the weights (LAC-9110), so a
    /// loaded vocoder does not hold every convolution twice.
    cpu_matrix: Option<Tensor>,
}

impl Conv1d {
    /// Load a Conv1d layer from a VarBuilder.
    ///
    /// Weight shape: [out_channels, in_channels/groups, kernel_size]
    ///
    /// Supports both plain `weight` tensors and weight-normalized
    /// `weight_g` + `weight_v` pairs (from PyTorch `weight_norm`).
    #[allow(clippy::too_many_arguments)]
    pub fn load(
        in_channels: usize,
        out_channels: usize,
        kernel_size: usize,
        stride: usize,
        padding: usize,
        dilation: usize,
        groups: usize,
        use_bias: bool,
        vb: VarBuilder,
    ) -> Result<Self> {
        let weight_shape = (out_channels, in_channels / groups, kernel_size);
        let weight = match vb.get(weight_shape, "weight") {
            Ok(w) => w,
            Err(_) => {
                // Fall back to weight normalization: weight = g * (v / ||v||)
                let weight_v = vb.get(weight_shape, "weight_v")?;
                // PyTorch stores weight_g as [out, 1, 1]; try 3D first, then 1D
                let weight_g = vb
                    .get((out_channels, 1, 1), "weight_g")
                    .or_else(|_| vb.get(out_channels, "weight_g"))?;
                apply_weight_norm(&weight_v, &weight_g)?
            }
        };
        let bias = if use_bias {
            Some(vb.get(out_channels, "bias")?)
        } else {
            None
        };
        let cpu_matrix = if cpu::applies(&weight) && stride == 1 && groups == 1 {
            Some(cpu::conv1d_matrix(&weight, bias.as_ref())?)
        } else {
            None
        };
        // The matrix replaces the weight; `weight()` rebuilds it on demand.
        let weight = if cpu_matrix.is_some() {
            None
        } else {
            Some(weight)
        };
        Ok(Self {
            weight,
            bias,
            stride,
            padding,
            dilation,
            groups,
            kernel: kernel_size,
            cpu_matrix,
        })
    }

    /// Forward pass: input shape [batch, in_channels, length]
    pub fn forward(&self, x: &Tensor) -> Result<Tensor> {
        // JUNO PATCH (LAC-9077): see `layers::cpu`.
        if let Some(matrix) = &self.cpu_matrix {
            if cpu::applies(x) && x.dim(0)? == 1 {
                return cpu::conv1d(x, matrix, self.kernel, self.padding, self.dilation);
            }
        }
        // Batch above one, or a dtype the CPU path does not take: candle's own
        // convolution, with the weight cut back out of the matrix if need be.
        let weight = self.weight()?;
        let out = if self.groups == 1 {
            x.conv1d(&weight, self.padding, self.stride, self.dilation, 1)?
        } else {
            // candle supports groups parameter
            x.conv1d(
                &weight,
                self.padding,
                self.stride,
                self.dilation,
                self.groups,
            )?
        };
        match &self.bias {
            Some(bias) => {
                let bias = bias.unsqueeze(0)?.unsqueeze(2)?;
                out.broadcast_add(&bias)
            }
            None => Ok(out),
        }
    }

    /// The weight, `[out, in / groups, kernel]`. A layer that runs on the CPU
    /// keeps only its matrix, so this copies the weight back out of it.
    pub fn weight(&self) -> Result<Tensor> {
        match (&self.weight, &self.cpu_matrix) {
            (Some(weight), _) => Ok(weight.clone()),
            (None, Some(matrix)) => cpu::conv1d_weight(matrix, self.kernel),
            (None, None) => candle_core::bail!("Conv1d holds no weight"),
        }
    }
}

/// 1D transposed convolution layer.
pub struct ConvTranspose1d {
    weight: Tensor,
    bias: Option<Tensor>,
    stride: usize,
    padding: usize,
    output_padding: usize,
    groups: usize,
}

impl ConvTranspose1d {
    /// Load a ConvTranspose1d from a VarBuilder.
    ///
    /// Weight shape: [in_channels, out_channels, kernel_size]
    ///
    /// Supports both plain `weight` tensors and weight-normalized
    /// `weight_g` + `weight_v` pairs.
    #[allow(clippy::too_many_arguments)]
    pub fn load(
        in_channels: usize,
        out_channels: usize,
        kernel_size: usize,
        stride: usize,
        padding: usize,
        output_padding: usize,
        groups: usize,
        use_bias: bool,
        vb: VarBuilder,
    ) -> Result<Self> {
        let weight_shape = (in_channels, out_channels / groups, kernel_size);
        let weight = match vb.get(weight_shape, "weight") {
            Ok(w) => w,
            Err(_) => {
                let weight_v = vb.get(weight_shape, "weight_v")?;
                // PyTorch stores weight_g as [in, 1, 1]; try 3D first, then 1D
                let weight_g = vb
                    .get((in_channels, 1, 1), "weight_g")
                    .or_else(|_| vb.get(in_channels, "weight_g"))?;
                apply_weight_norm(&weight_v, &weight_g)?
            }
        };
        let bias = if use_bias {
            Some(vb.get(out_channels, "bias")?)
        } else {
            None
        };
        Ok(Self {
            weight,
            bias,
            stride,
            padding,
            output_padding,
            groups,
        })
    }

    /// Forward pass: input shape [batch, in_channels, length]
    pub fn forward(&self, x: &Tensor) -> Result<Tensor> {
        // JUNO PATCH (LAC-9077): candle's CPU backend only multiplies matrices
        // for a transposed convolution with no padding. Any padding drops it
        // into a naive loop that took most of Kokoro's time on an Intel Mac.
        // Padding a transposed convolution only trims its two ends, so convolve
        // unpadded and trim here. Other devices keep candle's own path.
        let trim = if x.device().is_cpu() && self.output_padding == 0 && self.groups == 1 {
            self.padding
        } else {
            0
        };
        let mut out = x.conv_transpose1d(
            &self.weight,
            self.padding - trim,
            self.output_padding,
            self.stride,
            1, // dilation
            self.groups,
        )?;
        if trim > 0 {
            let length = out.dim(2)?.saturating_sub(2 * trim);
            out = out.narrow(2, trim, length)?.contiguous()?;
        }
        match &self.bias {
            Some(bias) => {
                let bias = bias.unsqueeze(0)?.unsqueeze(2)?;
                out.broadcast_add(&bias)
            }
            None => Ok(out),
        }
    }
}

/// Instance Normalization 1D.
///
/// Normalizes each channel independently across the spatial dimension.
/// Formula: (x - mean) / sqrt(var + eps) * weight + bias
pub struct InstanceNorm1d {
    weight: Option<Tensor>,
    bias: Option<Tensor>,
    eps: f32,
}

impl InstanceNorm1d {
    /// Load from VarBuilder with affine parameters.
    pub fn load(num_features: usize, eps: f32, affine: bool, vb: VarBuilder) -> Result<Self> {
        let (weight, bias) = if affine {
            (
                Some(vb.get(num_features, "weight")?),
                Some(vb.get(num_features, "bias")?),
            )
        } else {
            (None, None)
        };
        Ok(Self { weight, bias, eps })
    }

    /// JUNO PATCH (LAC-9077): `forward(x) * (1 + gamma) + beta` in one pass.
    /// `gamma` and `beta` are [batch, channels, 1].
    fn modulated_on_cpu(&self, x: &Tensor, gamma: &Tensor, beta: &Tensor) -> Result<Tensor> {
        let values = |t: &Tensor| t.contiguous()?.flatten_all()?.to_vec1::<f32>();
        let mut scale = values(gamma)?;
        let mut shift = values(beta)?;
        let weight = self.weight.as_ref().map(values).transpose()?;
        let bias = self.bias.as_ref().map(values).transpose()?;
        let channels = gamma.dim(1)?.max(1);
        for (index, (scale, shift)) in scale.iter_mut().zip(shift.iter_mut()).enumerate() {
            let channel = index % channels;
            let modulation = 1.0 + *scale;
            if let Some(bias) = bias.as_ref().and_then(|b| b.get(channel)) {
                *shift += bias * modulation;
            }
            let own = weight.as_ref().and_then(|w| w.get(channel));
            *scale = modulation * own.copied().unwrap_or(1.0);
        }
        cpu::normalize_then_modulate(x, self.eps, &scale, &shift)
    }

    /// Forward pass: input shape [batch, channels, length]
    pub fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let dtype = x.dtype();
        let x_f32 = x.to_dtype(candle_core::DType::F32)?;

        // Compute mean and variance per channel per batch element
        let mean = x_f32.mean_keepdim(2)?;
        let x_centered = x_f32.broadcast_sub(&mean)?;
        let var = x_centered.sqr()?.mean_keepdim(2)?;
        let var = var.broadcast_add(&scalar_like(&var, self.eps)?)?;
        let x_normed = x_centered.broadcast_div(&var.sqrt()?)?;

        let mut result = x_normed.to_dtype(dtype)?;

        if let Some(ref weight) = self.weight {
            let w = weight.unsqueeze(0)?.unsqueeze(2)?;
            result = result.broadcast_mul(&w)?;
        }
        if let Some(ref bias) = self.bias {
            let b = bias.unsqueeze(0)?.unsqueeze(2)?;
            result = result.broadcast_add(&b)?;
        }

        Ok(result)
    }
}

/// Adaptive Instance Normalization (AdaIN).
///
/// Applies InstanceNorm then modulates with style-dependent gamma/beta.
/// Used in Kokoro's ISTFTNet decoder.
pub struct AdaIn1d {
    norm: InstanceNorm1d,
    fc: candle_nn::Linear,
}

impl AdaIn1d {
    /// Load from VarBuilder.
    ///
    /// The InstanceNorm inside AdaIN does NOT have learnable affine
    /// parameters — the style-dependent gamma/beta from `fc` provide
    /// the affine modulation.
    pub fn load(style_dim: usize, num_features: usize, vb: VarBuilder) -> Result<Self> {
        let norm = InstanceNorm1d::load(num_features, 1e-5, true, vb.pp("norm"))
            .or_else(|_| InstanceNorm1d::load(num_features, 1e-5, false, vb.pp("norm")))?;
        let fc = candle_nn::linear(style_dim, num_features * 2, vb.pp("fc"))?;
        Ok(Self { norm, fc })
    }

    /// Forward pass.
    ///
    /// `x`: [batch, channels, length]
    /// `s`: [batch, style_dim]
    pub fn forward(&self, x: &Tensor, s: &Tensor) -> Result<Tensor> {
        let h = self.fc.forward(s)?;
        let h = h.unsqueeze(2)?;
        let half = h.dim(1)? / 2;
        let gamma = h.narrow(1, 0, half)?;
        let beta = h.narrow(1, half, half)?;

        // JUNO PATCH (LAC-9077): see `layers::cpu`.
        if cpu::applies(x) {
            return self.norm.modulated_on_cpu(x, &gamma, &beta);
        }

        let normed = self.norm.forward(x)?;
        let one = Tensor::ones_like(&gamma)?;
        normed
            .broadcast_mul(&one.add(&gamma)?)?
            .broadcast_add(&beta)
    }
}

/// Adaptive Layer Normalization.
///
/// Used in Kokoro's DurationEncoder.
pub struct AdaLayerNorm {
    fc: candle_nn::Linear,
    eps: f32,
    num_features: usize,
}

impl AdaLayerNorm {
    /// Load from VarBuilder.
    pub fn load(style_dim: usize, num_features: usize, vb: VarBuilder) -> Result<Self> {
        let fc = candle_nn::linear(style_dim, num_features * 2, vb.pp("fc"))?;
        Ok(Self {
            fc,
            eps: 1e-5,
            num_features,
        })
    }

    /// Forward pass.
    ///
    /// `x`: [batch, length, features]
    /// `s`: [batch, style_dim]
    pub fn forward(&self, x: &Tensor, s: &Tensor) -> Result<Tensor> {
        let h = self.fc.forward(s)?;
        let half = self.num_features;
        let gamma = h.narrow(1, 0, half)?.unsqueeze(1)?;
        let beta = h.narrow(1, half, half)?.unsqueeze(1)?;

        // Layer normalization
        let dtype = x.dtype();
        let x_f32 = x.to_dtype(candle_core::DType::F32)?;
        let mean = x_f32.mean_keepdim(candle_core::D::Minus1)?;
        let x_centered = x_f32.broadcast_sub(&mean)?;
        let var = x_centered.sqr()?.mean_keepdim(candle_core::D::Minus1)?;
        let var = var.broadcast_add(&scalar_like(&var, self.eps)?)?;
        let x_normed = x_centered.broadcast_div(&var.sqrt()?)?;
        let x_normed = x_normed.to_dtype(dtype)?;

        let one = Tensor::ones_like(&gamma)?;
        x_normed
            .broadcast_mul(&one.add(&gamma)?)?
            .broadcast_add(&beta)
    }
}

/// Weight normalization wrapper.
///
/// Applies weight normalization to a weight tensor: w = g * (v / ||v||)
/// During inference, the normalized weight is precomputed.
pub fn apply_weight_norm(weight: &Tensor, weight_g: &Tensor) -> Result<Tensor> {
    // weight_g: [out_channels, 1, 1] or [out_channels]
    // weight_v: [out_channels, in_channels, kernel_size]
    let norm = weight
        .sqr()?
        .sum_keepdim(candle_core::D::Minus1)?
        .sum_keepdim(candle_core::D::Minus2)?
        .sqrt()?;
    let weight_g = if weight_g.dims().len() == 1 {
        weight_g.unsqueeze(1)?.unsqueeze(2)?
    } else {
        weight_g.clone()
    };
    weight.broadcast_div(&norm)?.broadcast_mul(&weight_g)
}

/// Channel-wise Layer Normalization.
///
/// Like LayerNorm but loads `gamma`/`beta` instead of `weight`/`bias`.
/// Used by Kokoro's ChannelLayerNorm in the text encoder CNN.
pub struct ChannelNorm {
    gamma: Tensor,
    beta: Tensor,
    eps: f32,
}

impl ChannelNorm {
    /// Load from VarBuilder (expects `gamma` and `beta` tensors).
    pub fn load(num_features: usize, vb: VarBuilder) -> Result<Self> {
        let gamma = vb.get(num_features, "gamma")?;
        let beta = vb.get(num_features, "beta")?;
        Ok(Self {
            gamma,
            beta,
            eps: 1e-5,
        })
    }

    /// Forward pass: input shape [batch, features] or [batch, seq_len, features].
    /// Normalizes over the last dimension.
    pub fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let dtype = x.dtype();
        let x_f32 = x.to_dtype(candle_core::DType::F32)?;
        let mean = x_f32.mean_keepdim(candle_core::D::Minus1)?;
        let x_centered = x_f32.broadcast_sub(&mean)?;
        let var = x_centered.sqr()?.mean_keepdim(candle_core::D::Minus1)?;
        let var = var.broadcast_add(&scalar_like(&var, self.eps)?)?;
        let x_normed = x_centered.broadcast_div(&var.sqrt()?)?;
        let x_normed = x_normed.to_dtype(dtype)?;
        x_normed
            .broadcast_mul(&self.gamma)?
            .broadcast_add(&self.beta)
    }
}

/// Linear layer with weight normalization.
pub struct LinearNorm {
    weight: Tensor,
    bias: Option<Tensor>,
}

impl LinearNorm {
    /// Load from VarBuilder.
    pub fn load(in_features: usize, out_features: usize, vb: VarBuilder) -> Result<Self> {
        let weight = vb.get((out_features, in_features), "weight")?;
        let bias = vb.get(out_features, "bias").ok();
        Ok(Self { weight, bias })
    }

    /// Forward pass: x shape [..., in_features] → [..., out_features]
    pub fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let w_t = self.weight.t()?;
        let out = x.broadcast_matmul(&w_t)?;
        match &self.bias {
            Some(bias) => out.broadcast_add(bias),
            None => Ok(out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use candle_core::Device;

    #[test]
    fn test_instance_norm_shape() {
        let device = Device::Cpu;
        let x = Tensor::randn(0f32, 1.0, (2, 16, 100), &device).unwrap();

        let norm = InstanceNorm1d {
            weight: Some(Tensor::ones(16, candle_core::DType::F32, &device).unwrap()),
            bias: Some(Tensor::zeros(16, candle_core::DType::F32, &device).unwrap()),
            eps: 1e-5,
        };

        let out = norm.forward(&x).unwrap();
        assert_eq!(out.dims(), &[2, 16, 100]);
    }

    fn largest_difference(a: &Tensor, b: &Tensor) -> f32 {
        assert_eq!(a.dims(), b.dims());
        (a - b)
            .unwrap()
            .abs()
            .unwrap()
            .flatten_all()
            .unwrap()
            .max(0)
            .unwrap()
            .to_scalar::<f32>()
            .unwrap()
    }

    /// JUNO PATCH coverage (LAC-9110): the unpadded-then-trimmed transposed
    /// convolution must equal candle's own padded call, bias included.
    #[test]
    fn conv_transpose_trim_matches_padded_candle_call() {
        let device = Device::Cpu;
        // (stride, kernel, padding): Kokoro's upsamplers are 10/20/5 and 6/12/3.
        for (stride, kernel, padding) in [
            (1, 3, 1),
            (2, 4, 1),
            (3, 7, 2),
            (6, 12, 3),
            (10, 20, 5),
            (4, 8, 0),
        ] {
            for length in [1, 2, 9, 31] {
                let x = Tensor::randn(0f32, 1.0, (1, 5, length), &device).unwrap();
                let weight = Tensor::randn(0f32, 0.3, (5, 3, kernel), &device).unwrap();
                let bias = Tensor::randn(0f32, 1.0, 3, &device).unwrap();

                let theirs = x
                    .conv_transpose1d(&weight, padding, 0, stride, 1, 1)
                    .unwrap()
                    .broadcast_add(&bias.reshape((1, 3, 1)).unwrap())
                    .unwrap();
                let layer = ConvTranspose1d {
                    weight,
                    bias: Some(bias),
                    stride,
                    padding,
                    output_padding: 0,
                    groups: 1,
                };
                let ours = layer.forward(&x).unwrap();

                let off = largest_difference(&ours, &theirs);
                assert!(off < 1e-4, "{stride}/{kernel}/{padding}/{length}: {off}");
            }
        }
    }

    /// The patched `modulated_on_cpu` must equal `forward(x) * (1 + gamma) +
    /// beta` when the norm has its own affine weight and bias too.
    #[test]
    fn modulated_on_cpu_matches_forward_with_affine_norm() {
        let device = Device::Cpu;
        for batch in [1, 2] {
            for affine in [true, false] {
                let (channels, length) = (6, 257);
                let x = Tensor::randn(0.5f32, 2.0, (batch, channels, length), &device).unwrap();
                let gamma = Tensor::randn(0f32, 0.4, (batch, channels, 1), &device).unwrap();
                let beta = Tensor::randn(0f32, 1.0, (batch, channels, 1), &device).unwrap();
                let norm = InstanceNorm1d {
                    weight: affine.then(|| Tensor::randn(1f32, 0.3, channels, &device).unwrap()),
                    bias: affine.then(|| Tensor::randn(0f32, 0.5, channels, &device).unwrap()),
                    eps: 1e-5,
                };

                let theirs = norm
                    .forward(&x)
                    .unwrap()
                    .broadcast_mul(&(&gamma + 1.0).unwrap())
                    .unwrap()
                    .broadcast_add(&beta)
                    .unwrap();
                let ours = norm.modulated_on_cpu(&x, &gamma, &beta).unwrap();

                let off = largest_difference(&ours, &theirs);
                assert!(off < 1e-4, "batch {batch}, affine {affine}: {off}");
            }
        }
    }

    /// LAC-9110: a CPU `Conv1d` keeps one copy of its weights. The matrix has
    /// to answer for both the fast path and the batch-above-one fallback.
    #[test]
    fn cpu_conv1d_keeps_one_weight_and_still_serves_every_batch() {
        let device = Device::Cpu;
        let (inputs, outputs, kernel, padding, dilation) = (4, 3, 5, 4, 2);
        let weight = Tensor::randn(0f32, 0.3, (outputs, inputs, kernel), &device).unwrap();
        let bias = Tensor::randn(0f32, 1.0, outputs, &device).unwrap();
        let layer = Conv1d {
            weight: None,
            bias: Some(bias.clone()),
            stride: 1,
            padding,
            dilation,
            groups: 1,
            kernel,
            cpu_matrix: Some(cpu::conv1d_matrix(&weight, Some(&bias)).unwrap()),
        };

        assert!(layer.weight.is_none(), "the weight must not be held twice");
        let rebuilt = layer.weight().unwrap();
        assert_eq!(rebuilt.dims(), weight.dims());
        assert!(largest_difference(&rebuilt, &weight) < 1e-6);

        for batch in [1, 3] {
            let x = Tensor::randn(0f32, 1.0, (batch, inputs, 40), &device).unwrap();
            let theirs = x
                .conv1d(&weight, padding, 1, dilation, 1)
                .unwrap()
                .broadcast_add(&bias.reshape((1, outputs, 1)).unwrap())
                .unwrap();
            let ours = layer.forward(&x).unwrap();
            let off = largest_difference(&ours, &theirs);
            assert!(off < 1e-4, "batch {batch}: {off}");
        }
    }

    #[test]
    fn test_linear_norm() {
        let device = Device::Cpu;
        let weight = Tensor::randn(0f32, 0.1, (32, 16), &device).unwrap();
        let bias = Tensor::zeros(32, candle_core::DType::F32, &device).unwrap();
        let linear = LinearNorm {
            weight,
            bias: Some(bias),
        };
        let x = Tensor::randn(0f32, 1.0, (2, 10, 16), &device).unwrap();
        let out = linear.forward(&x).unwrap();
        assert_eq!(out.dims(), &[2, 10, 32]);
    }
}
