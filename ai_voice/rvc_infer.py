"""Self-contained PyTorch RVC v1/v2 + ONNX + RMVPE + ContentVec inference engine.

No fairseq, no pyworld, no C++ compiler required on Windows Python 3.12.

The model classes follow the RVC architecture from Retrieval-based-Voice-Conversion-WebUI
(https://github.com/RVC-Project/Retrieval-based-Voice-Conversion-WebUI), MIT License,
Copyright (c) RVC-Project contributors, so that its .pth checkpoints load unchanged.
"""

from __future__ import annotations

import math
import os
from pathlib import Path
from typing import List, Optional, Tuple

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F
from torch.nn.utils import remove_weight_norm, weight_norm


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

def get_padding(kernel_size: int, dilation: int = 1) -> int:
    return (kernel_size * dilation - dilation) // 2


def init_weights(m: nn.Module, mean: float = 0.0, std: float = 0.01) -> None:
    if m.__class__.__name__.find("Conv") != -1:
        m.weight.data.normal_(mean, std)


def sequence_mask(length: torch.Tensor, max_length: Optional[int] = None) -> torch.Tensor:
    if max_length is None:
        max_length = int(length.max().item())
    x = torch.arange(max_length, dtype=length.dtype, device=length.device)
    return x.unsqueeze(0) < length.unsqueeze(1)


def fused_add_tanh_sigmoid_multiply(input_a: torch.Tensor, input_b: torch.Tensor, n_channels: torch.Tensor) -> torch.Tensor:
    n_ch = int(n_channels[0])
    in_act = input_a + input_b
    t_act = torch.tanh(in_act[:, :n_ch, :])
    s_act = torch.sigmoid(in_act[:, n_ch:, :])
    return t_act * s_act


def convert_pad_shape(pad_shape: List[List[int]]) -> List[int]:
    l = pad_shape[::-1]
    return [item for sublist in l for item in sublist]


# ---------------------------------------------------------------------------
# RMVPE Pitch Extractor (PyTorch, loads standard RVC rmvpe.pt)
# ---------------------------------------------------------------------------

class BiGRU(nn.Module):
    def __init__(self, input_features: int, hidden_features: int, num_layers: int) -> None:
        super().__init__()
        self.gru = nn.GRU(
            input_features,
            hidden_features,
            num_layers=num_layers,
            batch_first=True,
            bidirectional=True,
        )

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.gru(x)[0]


class ConvBlockRes(nn.Module):
    def __init__(self, in_channels: int, out_channels: int, momentum: float = 0.01) -> None:
        super().__init__()
        self.conv = nn.Sequential(
            nn.Conv2d(in_channels, out_channels, kernel_size=(3, 3), stride=(1, 1), padding=(1, 1), bias=False),
            nn.BatchNorm2d(out_channels, momentum=momentum),
            nn.ReLU(),
            nn.Conv2d(out_channels, out_channels, kernel_size=(3, 3), stride=(1, 1), padding=(1, 1), bias=False),
            nn.BatchNorm2d(out_channels, momentum=momentum),
            nn.ReLU(),
        )
        self.shortcut = (
            nn.Conv2d(in_channels, out_channels, (1, 1)) if in_channels != out_channels else None
        )

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        if self.shortcut is not None:
            return self.conv(x) + self.shortcut(x)
        return self.conv(x) + x


class ResEncoderBlock(nn.Module):
    def __init__(self, in_channels: int, out_channels: int, kernel_size: Optional[Tuple[int, int]], n_blocks: int = 1, momentum: float = 0.01) -> None:
        super().__init__()
        self.conv = nn.ModuleList()
        self.conv.append(ConvBlockRes(in_channels, out_channels, momentum))
        for _ in range(n_blocks - 1):
            self.conv.append(ConvBlockRes(out_channels, out_channels, momentum))
        self.kernel_size = kernel_size
        self.pool = nn.AvgPool2d(kernel_size=kernel_size) if kernel_size is not None else None

    def forward(self, x: torch.Tensor):
        for conv in self.conv:
            x = conv(x)
        if self.pool is not None:
            return x, self.pool(x)
        return x


class Encoder(nn.Module):
    def __init__(self, in_channels: int, in_size: int, n_encoders: int, kernel_size: Tuple[int, int], n_blocks: int, en_de_layers: int = 5, inter_layers: int = 4, momentum: float = 0.01) -> None:
        super().__init__()
        self.bn = nn.BatchNorm2d(in_channels, momentum=momentum)
        self.layers = nn.ModuleList()
        self.latent_channels = []
        current_channels = in_channels
        for i in range(en_de_layers):
            out_ch = in_size * (2 ** i)
            self.layers.append(ResEncoderBlock(current_channels, out_ch, kernel_size, n_blocks, momentum))
            self.latent_channels.append([out_ch, out_ch])
            current_channels = out_ch
        self.out_channel = current_channels

    def forward(self, x: torch.Tensor):
        concat_tensors = []
        x = self.bn(x)
        for layer in self.layers:
            t, x = layer(x)
            concat_tensors.append(t)
        return x, concat_tensors


class Intermediate(nn.Module):
    def __init__(self, in_channels: int, out_channels: int, n_inters: int, n_blocks: int, momentum: float = 0.01) -> None:
        super().__init__()
        self.layers = nn.ModuleList()
        self.layers.append(ResEncoderBlock(in_channels, out_channels, None, n_blocks, momentum))
        for _ in range(n_inters - 1):
            self.layers.append(ResEncoderBlock(out_channels, out_channels, None, n_blocks, momentum))

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        for layer in self.layers:
            x = layer(x)
        return x


class ResDecoderBlock(nn.Module):
    def __init__(self, in_channels: int, out_channels: int, stride: Tuple[int, int], n_blocks: int = 1, momentum: float = 0.01) -> None:
        super().__init__()
        out_padding = (0, 1) if stride == (1, 2) else (1, 1)
        self.conv1 = nn.Sequential(
            nn.ConvTranspose2d(
                in_channels,
                out_channels,
                kernel_size=(3, 3),
                stride=stride,
                padding=(1, 1),
                output_padding=out_padding,
                bias=False,
            ),
            nn.BatchNorm2d(out_channels, momentum=momentum),
            nn.ReLU(),
        )
        self.conv2 = nn.ModuleList()
        self.conv2.append(ConvBlockRes(out_channels * 2, out_channels, momentum))
        for _ in range(n_blocks - 1):
            self.conv2.append(ConvBlockRes(out_channels, out_channels, momentum))

    def forward(self, x: torch.Tensor, concat_tensor: torch.Tensor) -> torch.Tensor:
        x = self.conv1(x)
        x = torch.cat((x, concat_tensor), dim=1)
        for conv in self.conv2:
            x = conv(x)
        return x


class Decoder(nn.Module):
    def __init__(self, in_channels: int, n_decoders: int, stride: Tuple[int, int], n_blocks: int, en_de_layers: int = 5, momentum: float = 0.01) -> None:
        super().__init__()
        self.layers = nn.ModuleList()
        for i in range(en_de_layers):
            out_ch = in_channels // 2
            self.layers.append(ResDecoderBlock(in_channels, out_ch, stride, n_blocks, momentum))
            in_channels = out_ch

    def forward(self, x: torch.Tensor, concat_tensors: List[torch.Tensor]) -> torch.Tensor:
        for i, layer in enumerate(self.layers):
            x = layer(x, concat_tensors[-1 - i])
        return x


class DeepUnet(nn.Module):
    def __init__(self, kernel_size: Tuple[int, int], n_blocks: int, en_de_layers: int = 5, inter_layers: int = 4, in_channels: int = 1, en_out_channels: int = 16) -> None:
        super().__init__()
        self.encoder = Encoder(in_channels, en_out_channels, en_de_layers, kernel_size, n_blocks, en_de_layers, inter_layers)
        self.intermediate = Intermediate(self.encoder.out_channel, self.encoder.out_channel * 2, inter_layers, n_blocks)
        self.decoder = Decoder(self.encoder.out_channel * 2, en_de_layers, kernel_size, n_blocks, en_de_layers)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        x, concat_tensors = self.encoder(x)
        x = self.intermediate(x)
        x = self.decoder(x, concat_tensors)
        return x


class E2E(nn.Module):
    def __init__(self, n_blocks: int, n_gru: int, kernel_size: Tuple[int, int], en_de_layers: int = 5, inter_layers: int = 4, in_channels: int = 1, en_out_channels: int = 16) -> None:
        super().__init__()
        self.unet = DeepUnet(kernel_size, n_blocks, en_de_layers, inter_layers, in_channels, en_out_channels)
        self.cnn = nn.Conv2d(en_out_channels, 3, (3, 3), padding=(1, 1))
        if n_gru:
            self.fc = nn.Sequential(
                BiGRU(3 * 128, 256, n_gru),
                nn.Linear(512, 360),
                nn.Dropout(0.25),
                nn.Sigmoid(),
            )
        else:
            self.fc = nn.Sequential(
                nn.Linear(3 * 128, 360),
                nn.Dropout(0.25),
                nn.Sigmoid(),
            )

    def forward(self, mel: torch.Tensor) -> torch.Tensor:
        mel = mel.transpose(-1, -2).unsqueeze(1)
        x = self.cnn(self.unet(mel)).transpose(1, 2).flatten(-2)
        x = self.fc(x)
        return x


def _hz_to_mel_htk(f: np.ndarray) -> np.ndarray:
    return 2595.0 * np.log10(1.0 + f / 700.0)


def _mel_to_hz_htk(m: np.ndarray) -> np.ndarray:
    return 700.0 * (10.0 ** (m / 2595.0) - 1.0)


def _create_mel_filterbank(sr: int = 16000, n_fft: int = 1024, n_mels: int = 128, fmin: float = 30.0, fmax: float = 8000.0) -> torch.Tensor:
    n_freqs = n_fft // 2 + 1
    fft_freqs = np.linspace(0.0, sr / 2.0, n_freqs)
    m_min = _hz_to_mel_htk(np.array([fmin]))[0]
    m_max = _hz_to_mel_htk(np.array([fmax]))[0]
    m_pts = np.linspace(m_min, m_max, n_mels + 2)
    f_pts = _mel_to_hz_htk(m_pts)

    weights = np.zeros((n_mels, n_freqs), dtype=np.float32)
    f_diff = np.diff(f_pts)
    ramps = f_pts[:, None] - fft_freqs[None, :]
    for i in range(n_mels):
        lower = -ramps[i] / (f_diff[i] + 1e-12)
        upper = ramps[i + 2] / (f_diff[i + 1] + 1e-12)
        weights[i] = np.maximum(0.0, np.minimum(lower, upper))
    # Slaney area normalization (matches librosa mel(htk=True, norm="slaney"))
    enorm = 2.0 / (f_pts[2 : n_mels + 2] - f_pts[:n_mels])
    weights *= enorm[:, None]
    return torch.from_numpy(weights)


class RMVPE:
    def __init__(self, model_path: str, device: str, is_half: bool) -> None:
        self.device = device
        self.is_half = is_half and device.startswith("cuda")
        ckpt = torch.load(model_path, map_location="cpu", weights_only=True)
        first_w = ckpt.get("unet.encoder.layers.0.conv.0.conv.0.weight")
        base = int(first_w.shape[0]) if first_w is not None else 16
        self.model = E2E(4, 1, (2, 2), en_out_channels=base)
        self.model.load_state_dict(ckpt, strict=True)
        self.model.eval()
        if self.is_half:
            self.model = self.model.half()
        self.model = self.model.to(device)

        self.mel_basis = _create_mel_filterbank(16000, 1024, 128, 30.0, 8000.0).to(device)
        self.hann_window = torch.hann_window(1024, device=device)
        cents = 20 * np.arange(360) + 1997.3794084376191
        self.cents_mapping = np.pad(cents, (4, 4))

    @torch.no_grad()
    def infer_from_audio(self, audio: np.ndarray, thred: float = 0.03) -> np.ndarray:
        audio_t = torch.from_numpy(audio).float().unsqueeze(0).to(self.device)
        fft = torch.stft(
            audio_t,
            n_fft=1024,
            hop_length=160,
            win_length=1024,
            window=self.hann_window,
            center=True,
            return_complex=True,
        )
        mag = torch.sqrt(fft.real.pow(2) + fft.imag.pow(2) + 1e-9)
        mel = torch.matmul(self.mel_basis, mag)
        mel = torch.log(torch.clamp(mel, min=1e-5))

        n_frames = mel.shape[-1]
        n_pad = 32 * ((n_frames - 1) // 32 + 1) - n_frames
        if n_pad > 0:
            mel = F.pad(mel, (0, n_pad), mode="constant")
        if self.is_half:
            mel = mel.half()

        hidden = self.model(mel).squeeze(0).float().cpu().numpy()[:n_frames]
        # Decode salience to Hz
        center = np.argmax(hidden, axis=1)
        salience = np.pad(hidden, ((0, 0), (4, 4)))
        idx = np.arange(center.shape[0])[:, None]
        offsets = center[:, None] + np.arange(9)[None, :]
        todo_salience = salience[idx, offsets]
        todo_cents = self.cents_mapping[offsets]
        product_sum = np.sum(todo_salience * todo_cents, axis=1)
        weight_sum = np.sum(todo_salience, axis=1)
        devided = np.divide(product_sum, weight_sum, out=np.zeros_like(product_sum), where=weight_sum > 1e-9)
        maxx = np.max(hidden, axis=1)
        devided[maxx <= thred] = 0.0
        f0 = 10.0 * (2.0 ** (devided / 1200.0))
        f0[f0 == 10.0] = 0.0
        return f0


# ---------------------------------------------------------------------------
# RVC v1/v2 Generator (SynthesizerTrnMs{256,768}NSFsid[_nono])
# ---------------------------------------------------------------------------

class LayerNorm(nn.Module):
    def __init__(self, channels: int, eps: float = 1e-5) -> None:
        super().__init__()
        self.channels = channels
        self.eps = eps
        self.gamma = nn.Parameter(torch.ones(channels))
        self.beta = nn.Parameter(torch.zeros(channels))

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        x = x.transpose(1, -1)
        x = F.layer_norm(x, (self.channels,), self.gamma, self.beta, self.eps)
        return x.transpose(1, -1)


class MultiHeadAttention(nn.Module):
    def __init__(self, channels: int, out_channels: int, n_heads: int, p_dropout: float = 0.0, window_size: Optional[int] = None) -> None:
        super().__init__()
        assert channels % n_heads == 0
        self.channels = channels
        self.out_channels = out_channels
        self.n_heads = n_heads
        self.p_dropout = p_dropout
        self.window_size = window_size
        self.k_channels = channels // n_heads
        self.conv_q = nn.Conv1d(channels, channels, 1)
        self.conv_k = nn.Conv1d(channels, channels, 1)
        self.conv_v = nn.Conv1d(channels, channels, 1)
        self.conv_o = nn.Conv1d(channels, out_channels, 1)
        self.drop = nn.Dropout(p_dropout)
        if window_size is not None:
            rel_stddev = self.k_channels ** -0.5
            self.emb_rel_k = nn.Parameter(torch.randn(1, window_size * 2 + 1, self.k_channels) * rel_stddev)
            self.emb_rel_v = nn.Parameter(torch.randn(1, window_size * 2 + 1, self.k_channels) * rel_stddev)

    def forward(self, x: torch.Tensor, c: torch.Tensor, attn_mask: Optional[torch.Tensor] = None) -> torch.Tensor:
        q = self.conv_q(x)
        k = self.conv_k(c)
        v = self.conv_v(c)
        x, _ = self.attention(q, k, v, mask=attn_mask)
        return self.conv_o(x)

    def attention(self, query: torch.Tensor, key: torch.Tensor, value: torch.Tensor, mask: Optional[torch.Tensor] = None):
        b, d, t_s = key.size()
        t_t = query.size(2)
        query = query.view(b, self.n_heads, self.k_channels, t_t).transpose(2, 3)
        key = key.view(b, self.n_heads, self.k_channels, t_s).transpose(2, 3)
        value = value.view(b, self.n_heads, self.k_channels, t_s).transpose(2, 3)
        scores = torch.matmul(query / math.sqrt(self.k_channels), key.transpose(-2, -1))
        if self.window_size is not None:
            key_rel = self._get_relative_embeddings(self.emb_rel_k, t_s)
            rel_logits = torch.matmul(query / math.sqrt(self.k_channels), key_rel.unsqueeze(0).transpose(-2, -1))
            scores_local = self._relative_position_to_absolute_position(rel_logits)
            scores = scores + scores_local
        if mask is not None:
            scores = scores.masked_fill(mask == 0, -1e4)
        p_attn = F.softmax(scores, dim=-1)
        p_attn = self.drop(p_attn)
        output = torch.matmul(p_attn, value)
        if self.window_size is not None:
            rel_weights = self._absolute_position_to_relative_position(p_attn)
            val_rel = self._get_relative_embeddings(self.emb_rel_v, t_s)
            output = output + torch.matmul(rel_weights, val_rel.unsqueeze(0))
        output = output.transpose(2, 3).contiguous().view(b, d, t_t)
        return output, p_attn

    def _get_relative_embeddings(self, rel_emb: torch.Tensor, length: int) -> torch.Tensor:
        pad_length = max(length - (self.window_size + 1), 0)
        slice_start = max((self.window_size + 1) - length, 0)
        slice_end = slice_start + 2 * length - 1
        if pad_length > 0:
            padded = F.pad(rel_emb, convert_pad_shape([[0, 0], [pad_length, pad_length], [0, 0]]))
        else:
            padded = rel_emb
        return padded[:, slice_start:slice_end]

    def _relative_position_to_absolute_position(self, x: torch.Tensor) -> torch.Tensor:
        batch, heads, length, _ = x.size()
        x = F.pad(x, convert_pad_shape([[0, 0], [0, 0], [0, 0], [0, 1]]))
        x_flat = x.view(batch, heads, length * 2 * length)
        x_flat = F.pad(x_flat, convert_pad_shape([[0, 0], [0, 0], [0, length - 1]]))
        x_final = x_flat.view(batch, heads, length + 1, 2 * length - 1)[:, :, :length, length - 1 :]
        return x_final

    def _absolute_position_to_relative_position(self, x: torch.Tensor) -> torch.Tensor:
        batch, heads, length, _ = x.size()
        x = F.pad(x, convert_pad_shape([[0, 0], [0, 0], [0, 0], [0, length - 1]]))
        x_flat = x.view(batch, heads, length ** 2 + length * (length - 1))
        x_flat = F.pad(x_flat, convert_pad_shape([[0, 0], [0, 0], [length, 0]]))
        x_final = x_flat.view(batch, heads, length, 2 * length)[:, :, :, 1:]
        return x_final


class FFN(nn.Module):
    def __init__(self, in_channels: int, out_channels: int, filter_channels: int, kernel_size: int, p_dropout: float = 0.0) -> None:
        super().__init__()
        self.kernel_size = kernel_size
        self.conv_1 = nn.Conv1d(in_channels, filter_channels, kernel_size)
        self.conv_2 = nn.Conv1d(filter_channels, out_channels, kernel_size)
        self.drop = nn.Dropout(p_dropout)

    def forward(self, x: torch.Tensor, x_mask: torch.Tensor) -> torch.Tensor:
        x = self.conv_1(self._pad(x * x_mask))
        x = torch.relu(x)
        x = self.drop(x)
        x = self.conv_2(self._pad(x * x_mask))
        return x * x_mask

    def _pad(self, x: torch.Tensor) -> torch.Tensor:
        if self.kernel_size == 1:
            return x
        p_l = (self.kernel_size - 1) // 2
        p_r = self.kernel_size // 2
        return F.pad(x, convert_pad_shape([[0, 0], [0, 0], [p_l, p_r]]))


class EncoderTransformer(nn.Module):
    def __init__(self, hidden_channels: int, filter_channels: int, n_heads: int, n_layers: int, kernel_size: int = 1, p_dropout: float = 0.0, window_size: int = 10) -> None:
        super().__init__()
        self.n_layers = n_layers
        self.drop = nn.Dropout(p_dropout)
        self.attn_layers = nn.ModuleList()
        self.norm_layers_1 = nn.ModuleList()
        self.ffn_layers = nn.ModuleList()
        self.norm_layers_2 = nn.ModuleList()
        for _ in range(n_layers):
            self.attn_layers.append(MultiHeadAttention(hidden_channels, hidden_channels, n_heads, p_dropout=p_dropout, window_size=window_size))
            self.norm_layers_1.append(LayerNorm(hidden_channels))
            self.ffn_layers.append(FFN(hidden_channels, hidden_channels, filter_channels, kernel_size, p_dropout=p_dropout))
            self.norm_layers_2.append(LayerNorm(hidden_channels))

    def forward(self, x: torch.Tensor, x_mask: torch.Tensor) -> torch.Tensor:
        attn_mask = x_mask.unsqueeze(2) * x_mask.unsqueeze(-1)
        x = x * x_mask
        for i in range(self.n_layers):
            y = self.attn_layers[i](x, x, attn_mask)
            y = self.drop(y)
            x = self.norm_layers_1[i](x + y)
            y = self.ffn_layers[i](x, x_mask)
            y = self.drop(y)
            x = self.norm_layers_2[i](x + y)
        return x * x_mask


class TextEncoder(nn.Module):
    def __init__(self, in_channels: int, out_channels: int, hidden_channels: int, filter_channels: int, n_heads: int, n_layers: int, kernel_size: int, p_dropout: float, f0: bool = True) -> None:
        super().__init__()
        self.out_channels = out_channels
        self.hidden_channels = hidden_channels
        self.emb_phone = nn.Linear(in_channels, hidden_channels)
        self.lrelu = nn.LeakyReLU(0.1, inplace=True)
        self.emb_pitch = nn.Embedding(256, hidden_channels) if f0 else None
        self.encoder = EncoderTransformer(hidden_channels, filter_channels, n_heads, n_layers, kernel_size, float(p_dropout))
        self.proj = nn.Conv1d(hidden_channels, out_channels * 2, 1)

    def forward(self, phone: torch.Tensor, pitch: Optional[torch.Tensor], lengths: torch.Tensor):
        if pitch is None:
            x = self.emb_phone(phone)
        else:
            x = self.emb_phone(phone) + self.emb_pitch(pitch)
        x = x * math.sqrt(self.hidden_channels)
        x = self.lrelu(x)
        x = torch.transpose(x, 1, -1)
        x_mask = torch.unsqueeze(sequence_mask(lengths, x.size(2)), 1).to(x.dtype)
        x = self.encoder(x * x_mask, x_mask)
        stats = self.proj(x) * x_mask
        m, logs = torch.split(stats, self.out_channels, dim=1)
        return m, logs, x_mask


class WN(nn.Module):
    def __init__(self, hidden_channels: int, kernel_size: int, dilation_rate: int, n_layers: int, gin_channels: int = 0, p_dropout: float = 0.0) -> None:
        super().__init__()
        self.hidden_channels = hidden_channels
        self.n_layers = n_layers
        self.gin_channels = gin_channels
        self.in_layers = nn.ModuleList()
        self.res_skip_layers = nn.ModuleList()
        self.drop = nn.Dropout(p_dropout)
        if gin_channels != 0:
            self.cond_layer = weight_norm(nn.Conv1d(gin_channels, 2 * hidden_channels * n_layers, 1), name="weight")
        for i in range(n_layers):
            dilation = dilation_rate ** i
            padding = (kernel_size * dilation - dilation) // 2
            self.in_layers.append(weight_norm(nn.Conv1d(hidden_channels, 2 * hidden_channels, kernel_size, dilation=dilation, padding=padding), name="weight"))
            res_skip_ch = hidden_channels if i == n_layers - 1 else 2 * hidden_channels
            self.res_skip_layers.append(weight_norm(nn.Conv1d(hidden_channels, res_skip_ch, 1), name="weight"))

    def forward(self, x: torch.Tensor, x_mask: torch.Tensor, g: Optional[torch.Tensor] = None) -> torch.Tensor:
        output = torch.zeros_like(x)
        n_channels_tensor = torch.IntTensor([self.hidden_channels])
        if g is not None:
            g = self.cond_layer(g)
        for i in range(self.n_layers):
            x_in = self.in_layers[i](x)
            if g is not None:
                cond_offset = i * 2 * self.hidden_channels
                g_l = g[:, cond_offset : cond_offset + 2 * self.hidden_channels, :]
            else:
                g_l = torch.zeros_like(x_in)
            acts = fused_add_tanh_sigmoid_multiply(x_in, g_l, n_channels_tensor)
            acts = self.drop(acts)
            res_skip_acts = self.res_skip_layers[i](acts)
            if i < self.n_layers - 1:
                res_acts = res_skip_acts[:, : self.hidden_channels, :]
                x = (x + res_acts) * x_mask
                output = output + res_skip_acts[:, self.hidden_channels :, :]
            else:
                output = output + res_skip_acts
        return output * x_mask

    def remove_weight_norm(self) -> None:
        if self.gin_channels != 0:
            remove_weight_norm(self.cond_layer)
        for l in self.in_layers:
            remove_weight_norm(l)
        for l in self.res_skip_layers:
            remove_weight_norm(l)


class Flip(nn.Module):
    def forward(self, x: torch.Tensor, *args, reverse: bool = False, **kwargs):
        x = torch.flip(x, [1])
        return x if reverse else (x, torch.zeros(x.size(0), dtype=x.dtype, device=x.device))


class ResidualCouplingLayer(nn.Module):
    def __init__(self, channels: int, hidden_channels: int, kernel_size: int, dilation_rate: int, n_layers: int, p_dropout: float = 0.0, gin_channels: int = 0) -> None:
        super().__init__()
        self.half_channels = channels // 2
        self.pre = nn.Conv1d(self.half_channels, hidden_channels, 1)
        self.enc = WN(hidden_channels, kernel_size, dilation_rate, n_layers, p_dropout=p_dropout, gin_channels=gin_channels)
        self.post = nn.Conv1d(hidden_channels, self.half_channels, 1)

    def forward(self, x: torch.Tensor, x_mask: torch.Tensor, g: Optional[torch.Tensor] = None, reverse: bool = False):
        x0, x1 = torch.split(x, [self.half_channels] * 2, 1)
        h = self.pre(x0) * x_mask
        h = self.enc(h, x_mask, g=g)
        stats = self.post(h) * x_mask
        m = stats
        if not reverse:
            x1 = m + x1 * x_mask
            return torch.cat([x0, x1], 1), torch.zeros(x.size(0), dtype=x.dtype, device=x.device)
        x1 = (x1 - m) * x_mask
        return torch.cat([x0, x1], 1)

    def remove_weight_norm(self) -> None:
        self.enc.remove_weight_norm()


class ResidualCouplingBlock(nn.Module):
    def __init__(self, channels: int, hidden_channels: int, kernel_size: int, dilation_rate: int, n_layers: int, n_flows: int = 4, gin_channels: int = 0) -> None:
        super().__init__()
        self.flows = nn.ModuleList()
        for _ in range(n_flows):
            self.flows.append(ResidualCouplingLayer(channels, hidden_channels, kernel_size, dilation_rate, n_layers, gin_channels=gin_channels))
            self.flows.append(Flip())

    def forward(self, x: torch.Tensor, x_mask: torch.Tensor, g: Optional[torch.Tensor] = None, reverse: bool = False) -> torch.Tensor:
        if not reverse:
            for flow in self.flows:
                x, _ = flow(x, x_mask, g=g, reverse=reverse)
        else:
            for flow in reversed(self.flows):
                x = flow(x, x_mask, g=g, reverse=reverse)
        return x

    def remove_weight_norm(self) -> None:
        for i in range(0, len(self.flows), 2):
            self.flows[i].remove_weight_norm()


class ResBlock1(nn.Module):
    def __init__(self, channels: int, kernel_size: int = 3, dilation: Tuple[int, int, int] = (1, 3, 5)) -> None:
        super().__init__()
        self.convs1 = nn.ModuleList([
            weight_norm(nn.Conv1d(channels, channels, kernel_size, 1, dilation=d, padding=get_padding(kernel_size, d)))
            for d in dilation
        ])
        self.convs2 = nn.ModuleList([
            weight_norm(nn.Conv1d(channels, channels, kernel_size, 1, dilation=1, padding=get_padding(kernel_size, 1)))
            for _ in dilation
        ])

    def forward(self, x: torch.Tensor, x_mask: Optional[torch.Tensor] = None) -> torch.Tensor:
        for c1, c2 in zip(self.convs1, self.convs2):
            xt = F.leaky_relu(x, 0.1)
            if x_mask is not None:
                xt = xt * x_mask
            xt = c1(xt)
            xt = F.leaky_relu(xt, 0.1)
            if x_mask is not None:
                xt = xt * x_mask
            xt = c2(xt)
            x = xt + x
        return x * x_mask if x_mask is not None else x

    def remove_weight_norm(self) -> None:
        for l in self.convs1:
            remove_weight_norm(l)
        for l in self.convs2:
            remove_weight_norm(l)


class SineGen(nn.Module):
    def __init__(self, samp_rate: int, harmonic_num: int = 0, sine_amp: float = 0.1, noise_std: float = 0.003, voiced_threshold: float = 0.0) -> None:
        super().__init__()
        self.sine_amp = sine_amp
        self.noise_std = noise_std
        self.harmonic_num = harmonic_num
        self.dim = self.harmonic_num + 1
        self.sampling_rate = samp_rate
        self.voiced_threshold = voiced_threshold

    def _f02uv(self, f0: torch.Tensor) -> torch.Tensor:
        return (f0 > self.voiced_threshold).float()

    @torch.no_grad()
    def forward(self, f0: torch.Tensor, upp: int):
        f0 = f0[:, None].transpose(1, 2)  # [B, L, 1]
        f0_buf = torch.zeros(f0.shape[0], f0.shape[1], self.dim, device=f0.device, dtype=f0.dtype)
        f0_buf[:, :, 0] = f0[:, :, 0]
        for idx in range(self.harmonic_num):
            f0_buf[:, :, idx + 1] = f0_buf[:, :, 0] * (idx + 2)
        rad_values = (f0_buf / self.sampling_rate) % 1
        rand_ini = torch.rand(f0_buf.shape[0], f0_buf.shape[2], device=f0_buf.device, dtype=f0_buf.dtype)
        rand_ini[:, 0] = 0
        rad_values[:, 0, :] = rad_values[:, 0, :] + rand_ini
        tmp_over_one = torch.cumsum(rad_values, 1)
        tmp_over_one = tmp_over_one * upp
        tmp_over_one = F.interpolate(tmp_over_one.transpose(2, 1), scale_factor=upp, mode="linear", align_corners=True).transpose(2, 1)
        rad_values = F.interpolate(rad_values.transpose(2, 1), scale_factor=upp, mode="nearest").transpose(2, 1)
        tmp_over_one %= 1
        tmp_over_one_idx = (tmp_over_one[:, 1:, :] - tmp_over_one[:, :-1, :]) < 0
        cumsum_shift = torch.zeros_like(rad_values)
        cumsum_shift[:, 1:, :] = tmp_over_one_idx * -1.0
        sine_waves = torch.sin(torch.cumsum(rad_values + cumsum_shift, dim=1) * 2 * math.pi)
        sine_waves = sine_waves * self.sine_amp
        uv = self._f02uv(f0)
        uv = F.interpolate(uv.transpose(2, 1), scale_factor=upp, mode="nearest").transpose(2, 1)
        noise_amp = uv * self.noise_std + (1 - uv) * self.sine_amp / 3.0
        noise = noise_amp * torch.randn_like(sine_waves)
        sine_waves = sine_waves * uv + noise
        return sine_waves, uv, noise


class SourceModuleHnNSF(nn.Module):
    def __init__(self, sampling_rate: int, harmonic_num: int = 0, sine_amp: float = 0.1, add_noise_std: float = 0.003, voiced_threshold: float = 0.0) -> None:
        super().__init__()
        self.sine_amp = sine_amp
        self.noise_std = add_noise_std
        self.l_sin_gen = SineGen(sampling_rate, harmonic_num, sine_amp, add_noise_std, voiced_threshold)
        self.l_linear = nn.Linear(harmonic_num + 1, 1)
        self.l_tanh = nn.Tanh()

    def forward(self, x: torch.Tensor, upp: int = 1):
        sine_wavs, uv, _ = self.l_sin_gen(x, upp)
        sine_wavs = sine_wavs.to(dtype=self.l_linear.weight.dtype)
        sine_merge = self.l_tanh(self.l_linear(sine_wavs))
        return sine_merge, None, None


class GeneratorNSF(nn.Module):
    def __init__(self, initial_channel: int, resblock_kernel_sizes: List[int], resblock_dilation_sizes: List[List[int]], upsample_rates: List[int], upsample_initial_channel: int, upsample_kernel_sizes: List[int], gin_channels: int, sr: int) -> None:
        super().__init__()
        self.num_kernels = len(resblock_kernel_sizes)
        self.num_upsamples = len(upsample_rates)
        self.upp = int(np.prod(upsample_rates))
        self.f0_upsamp = nn.Upsample(scale_factor=self.upp)
        self.m_source = SourceModuleHnNSF(sampling_rate=sr, harmonic_num=0)
        self.noise_convs = nn.ModuleList()
        self.conv_pre = nn.Conv1d(initial_channel, upsample_initial_channel, 7, 1, padding=3)
        self.ups = nn.ModuleList()
        self.resblocks = nn.ModuleList()
        for i, (u, k) in enumerate(zip(upsample_rates, upsample_kernel_sizes)):
            c_cur = upsample_initial_channel // (2 ** (i + 1))
            self.ups.append(weight_norm(nn.ConvTranspose1d(upsample_initial_channel // (2 ** i), c_cur, k, u, padding=(k - u) // 2)))
            if i + 1 < len(upsample_rates):
                stride_f0 = int(np.prod(upsample_rates[i + 1 :]))
                self.noise_convs.append(nn.Conv1d(1, c_cur, kernel_size=stride_f0 * 2, stride=stride_f0, padding=stride_f0 // 2))
            else:
                self.noise_convs.append(nn.Conv1d(1, c_cur, kernel_size=1))
            for k_r, d_r in zip(resblock_kernel_sizes, resblock_dilation_sizes):
                self.resblocks.append(ResBlock1(c_cur, k_r, tuple(d_r)))
        self.conv_post = nn.Conv1d(c_cur, 1, 7, 1, padding=3, bias=False)
        self.cond = nn.Conv1d(gin_channels, upsample_initial_channel, 1) if gin_channels != 0 else None

    def forward(self, x: torch.Tensor, f0: torch.Tensor, g: Optional[torch.Tensor] = None) -> torch.Tensor:
        har_source, _, _ = self.m_source(f0, self.upp)
        har_source = har_source.transpose(1, 2)
        x = self.conv_pre(x)
        if g is not None and self.cond is not None:
            x = x + self.cond(g)
        for i in range(self.num_upsamples):
            x = F.leaky_relu(x, 0.1)
            x = self.ups[i](x)
            x_source = self.noise_convs[i](har_source)
            x = x + x_source
            xs = None
            for j in range(self.num_kernels):
                r = self.resblocks[i * self.num_kernels + j](x)
                xs = r if xs is None else xs + r
            x = xs / self.num_kernels
        x = F.leaky_relu(x)
        x = self.conv_post(x)
        return torch.tanh(x)

    def remove_weight_norm(self) -> None:
        for l in self.ups:
            remove_weight_norm(l)
        for l in self.resblocks:
            l.remove_weight_norm()


class GeneratorNoF0(nn.Module):
    def __init__(self, initial_channel: int, resblock_kernel_sizes: List[int], resblock_dilation_sizes: List[List[int]], upsample_rates: List[int], upsample_initial_channel: int, upsample_kernel_sizes: List[int], gin_channels: int) -> None:
        super().__init__()
        self.num_kernels = len(resblock_kernel_sizes)
        self.num_upsamples = len(upsample_rates)
        self.conv_pre = nn.Conv1d(initial_channel, upsample_initial_channel, 7, 1, padding=3)
        self.ups = nn.ModuleList()
        self.resblocks = nn.ModuleList()
        for i, (u, k) in enumerate(zip(upsample_rates, upsample_kernel_sizes)):
            c_cur = upsample_initial_channel // (2 ** (i + 1))
            self.ups.append(weight_norm(nn.ConvTranspose1d(upsample_initial_channel // (2 ** i), c_cur, k, u, padding=(k - u) // 2)))
            for k_r, d_r in zip(resblock_kernel_sizes, resblock_dilation_sizes):
                self.resblocks.append(ResBlock1(c_cur, k_r, tuple(d_r)))
        self.conv_post = nn.Conv1d(c_cur, 1, 7, 1, padding=3, bias=False)
        self.cond = nn.Conv1d(gin_channels, upsample_initial_channel, 1) if gin_channels != 0 else None

    def forward(self, x: torch.Tensor, g: Optional[torch.Tensor] = None) -> torch.Tensor:
        x = self.conv_pre(x)
        if g is not None and self.cond is not None:
            x = x + self.cond(g)
        for i in range(self.num_upsamples):
            x = F.leaky_relu(x, 0.1)
            x = self.ups[i](x)
            xs = None
            for j in range(self.num_kernels):
                r = self.resblocks[i * self.num_kernels + j](x)
                xs = r if xs is None else xs + r
            x = xs / self.num_kernels
        x = F.leaky_relu(x)
        x = self.conv_post(x)
        return torch.tanh(x)

    def remove_weight_norm(self) -> None:
        for l in self.ups:
            remove_weight_norm(l)
        for l in self.resblocks:
            l.remove_weight_norm()


class SynthesizerTrn(nn.Module):
    def __init__(self, spec_channels: int, segment_size: int, inter_channels: int, hidden_channels: int, filter_channels: int, n_heads: int, n_layers: int, kernel_size: int, p_dropout: float, resblock: str, resblock_kernel_sizes: List[int], resblock_dilation_sizes: List[List[int]], upsample_rates: List[int], upsample_initial_channel: int, upsample_kernel_sizes: List[int], spk_embed_dim: int, gin_channels: int, sr: int, feat_dim: int, use_f0: bool) -> None:
        super().__init__()
        self.use_f0 = use_f0
        self.enc_p = TextEncoder(feat_dim, inter_channels, hidden_channels, filter_channels, n_heads, n_layers, kernel_size, float(p_dropout), f0=use_f0)
        if use_f0:
            self.dec = GeneratorNSF(inter_channels, resblock_kernel_sizes, resblock_dilation_sizes, upsample_rates, upsample_initial_channel, upsample_kernel_sizes, gin_channels, sr)
        else:
            self.dec = GeneratorNoF0(inter_channels, resblock_kernel_sizes, resblock_dilation_sizes, upsample_rates, upsample_initial_channel, upsample_kernel_sizes, gin_channels)
        self.flow = ResidualCouplingBlock(inter_channels, hidden_channels, 5, 1, 3, gin_channels=gin_channels)
        self.emb_g = nn.Embedding(spk_embed_dim, gin_channels)

    def remove_weight_norm(self) -> None:
        self.dec.remove_weight_norm()
        self.flow.remove_weight_norm()

    @torch.no_grad()
    def infer(self, phone: torch.Tensor, phone_lengths: torch.Tensor, pitch: Optional[torch.Tensor], nsff0: Optional[torch.Tensor], sid: torch.Tensor) -> torch.Tensor:
        g = self.emb_g(sid).unsqueeze(-1)
        m_p, logs_p, x_mask = self.enc_p(phone, pitch, phone_lengths)
        z_p = (m_p + torch.exp(logs_p) * torch.randn_like(m_p) * 0.66666) * x_mask
        z = self.flow(z_p, x_mask, g=g, reverse=True)
        if self.use_f0:
            o = self.dec(z * x_mask, nsff0, g=g)
        else:
            o = self.dec(z * x_mask, g=g)
        return o


# ---------------------------------------------------------------------------
# Unified RVC Voice Converter (supports .pth v1/v2 + .index + .onnx)
# ---------------------------------------------------------------------------

class RvcConverter:
    def __init__(self, models_dir: str) -> None:
        self.models_dir = Path(models_dir)
        self.device = "cuda:0" if torch.cuda.is_available() else "cpu"
        self.is_half = self.device.startswith("cuda")

        contentvec_dir = self.models_dir / "contentvec"
        rmvpe_path = self.models_dir / "rmvpe.pt"
        if not contentvec_dir.exists() or not rmvpe_path.exists():
            raise FileNotFoundError(
                f"Base AI models missing in {self.models_dir}. Run setup_rvc.ps1 first."
            )

        from transformers import HubertModel

        self.hubert = HubertModel.from_pretrained(str(contentvec_dir), local_files_only=True)
        self.hubert.eval()
        if self.is_half:
            self.hubert = self.hubert.half()
        self.hubert = self.hubert.to(self.device)

        self.rmvpe = RMVPE(str(rmvpe_path), self.device, self.is_half)

        self.net_g: Optional[SynthesizerTrn] = None
        self.onnx_sess = None
        self.onnx_inputs = set()
        self.tgt_sr: int = 48000
        self.use_f0: bool = True
        self.version: str = "v2"
        self.faiss_index = None
        self.index_vecs: Optional[np.ndarray] = None
        self.loaded_name: str = ""

    def device_label(self) -> str:
        if self.device.startswith("cuda"):
            return "CUDA"
        return "CPU"

    def load_model(self, model_path: str, index_path: str = "") -> str:
        p = Path(model_path)
        if not p.exists():
            raise FileNotFoundError(f"Model file not found: {model_path}")

        self.net_g = None
        self.onnx_sess = None
        self.faiss_index = None
        self.index_vecs = None

        if p.suffix.lower() == ".onnx":
            import onnxruntime as ort

            providers = []
            avail = ort.get_available_providers()
            for cand in ("CUDAExecutionProvider", "DmlExecutionProvider", "CPUExecutionProvider"):
                if cand in avail:
                    providers.append(cand)
            self.onnx_sess = ort.InferenceSession(str(p), providers=providers or ["CPUExecutionProvider"])
            self.onnx_inputs = {inp.name for inp in self.onnx_sess.get_inputs()}
            self.tgt_sr = 40000
            self.use_f0 = "pitch" in self.onnx_inputs
            self.version = "v2"
            self.loaded_name = p.stem
            return f"ONNX ({self.onnx_sess.get_providers()[0].replace('ExecutionProvider', '')})"

        cpt = torch.load(str(p), map_location="cpu", weights_only=False)
        if "config" not in cpt or "weight" not in cpt:
            raise ValueError(f"Unsupported .pth checkpoint format: {p.name}")

        cfg = list(cpt["config"])
        self.tgt_sr = int(cfg[-1])
        cfg[-3] = int(cpt["weight"]["emb_g.weight"].shape[0])
        self.use_f0 = bool(cpt.get("f0", 1))
        self.version = str(cpt.get("version", "v1"))
        feat_dim = 768 if self.version == "v2" else 256

        spec_ch, seg_sz, inter_ch, hidden_ch, filter_ch, n_heads, n_layers, k_sz, p_drop, resblock, rb_k, rb_d, up_r, up_ch, up_k, spk_dim, gin_ch, sr = cfg
        net_g = SynthesizerTrn(
            spec_ch, seg_sz, inter_ch, hidden_ch, filter_ch, n_heads, n_layers, k_sz, p_drop,
            resblock, rb_k, rb_d, up_r, up_ch, up_k, spk_dim, gin_ch, sr, feat_dim, self.use_f0
        )
        net_g.load_state_dict(cpt["weight"], strict=False)
        net_g.remove_weight_norm()
        net_g.eval()
        if self.is_half:
            net_g = net_g.half()
        self.net_g = net_g.to(self.device)

        if index_path and os.path.exists(index_path):
            try:
                import faiss

                idx = faiss.read_index(index_path)
                self.faiss_index = idx
                self.index_vecs = idx.reconstruct_n(0, idx.ntotal)
            except Exception:
                self.faiss_index = None
                self.index_vecs = None

        self.loaded_name = p.stem
        return self.device_label()

    @torch.no_grad()
    def convert_16k(
        self,
        audio_16k: np.ndarray,
        pitch_st: float = 0.0,
        index_rate: float = 0.5,
        protect: float = 0.33,
    ) -> Tuple[np.ndarray, int]:
        if self.net_g is None and self.onnx_sess is None:
            return audio_16k, 16000

        # 1. ContentVec features at 50 Hz (20 ms frames)
        x_t = torch.from_numpy(audio_16k).float().unsqueeze(0).to(self.device)
        if self.is_half:
            x_t = x_t.half()
        out = self.hubert(x_t, output_hidden_states=True)
        if self.version == "v2":
            feats = out.hidden_states[12] if hasattr(out, "hidden_states") and len(out.hidden_states) > 12 else out.last_hidden_state
        else:
            h9 = out.hidden_states[9] if hasattr(out, "hidden_states") and len(out.hidden_states) > 9 else out.last_hidden_state
            feats = h9[:, :, :256]

        feats0 = feats.clone()

        # 2. Optional FAISS retrieval blend
        if self.faiss_index is not None and self.index_vecs is not None and index_rate > 0.0:
            npy = feats[0].detach().float().cpu().numpy().astype(np.float32)
            score, ix = self.faiss_index.search(npy, k=8)
            weight = np.square(1.0 / np.maximum(score, 1e-6))
            weight /= np.sum(weight, axis=1, keepdims=True)
            retrieved = np.sum(self.index_vecs[ix] * np.expand_dims(weight, axis=2), axis=1)
            retrieved_t = torch.from_numpy(retrieved).to(self.device, dtype=feats.dtype).unsqueeze(0)
            feats = retrieved_t * index_rate + feats * (1.0 - index_rate)

        # Upsample 50 Hz -> 100 Hz (10 ms frames) to match RMVPE & RVC generator
        feats = F.interpolate(feats.permute(0, 2, 1), scale_factor=2, mode="nearest").permute(0, 2, 1)
        feats0 = F.interpolate(feats0.permute(0, 2, 1), scale_factor=2, mode="nearest").permute(0, 2, 1)

        p_len = min(feats.shape[1], max(1, len(audio_16k) // 160))
        feats = feats[:, :p_len, :]
        feats0 = feats0[:, :p_len, :]

        pitch_t = None
        nsff0_t = None
        if self.use_f0:
            f0 = self.rmvpe.infer_from_audio(audio_16k, thred=0.03)
            f0 = f0 * (2.0 ** (pitch_st / 12.0))
            if len(f0) < p_len:
                f0 = np.pad(f0, (0, p_len - len(f0)), mode="edge")
            else:
                f0 = f0[:p_len]

            f0_min, f0_max = 50.0, 1100.0
            f0_mel_min = 1127.0 * np.log(1.0 + f0_min / 700.0)
            f0_mel_max = 1127.0 * np.log(1.0 + f0_max / 700.0)
            f0_mel = 1127.0 * np.log(1.0 + f0 / 700.0)
            voiced = f0_mel > 0
            f0_mel[voiced] = (f0_mel[voiced] - f0_mel_min) * 254.0 / (f0_mel_max - f0_mel_min) + 1.0
            f0_mel[f0_mel <= 1.0] = 1.0
            f0_mel[f0_mel > 255.0] = 255.0
            pitch_np = np.rint(f0_mel).astype(np.int64)

            if protect < 0.5 and self.faiss_index is not None:
                pitchff = f0.copy()
                pitchff[f0 > 0] = 1.0
                pitchff[f0 < 1] = protect
                pf_t = torch.from_numpy(pitchff).to(self.device, dtype=feats.dtype).unsqueeze(0).unsqueeze(-1)
                feats = feats * pf_t + feats0 * (1.0 - pf_t)

            pitch_t = torch.from_numpy(pitch_np).unsqueeze(0).to(self.device)
            nsff0_t = torch.from_numpy(f0.astype(np.float32)).unsqueeze(0).to(self.device)

        if self.onnx_sess is not None:
            feed = {
                "phone": feats.float().cpu().numpy(),
                "phone_lengths": np.array([p_len], dtype=np.int64),
                "ds": np.array([0], dtype=np.int64),
                "rnd": np.random.randn(1, 192, p_len).astype(np.float32),
            }
            if "pitch" in self.onnx_inputs and pitch_t is not None:
                feed["pitch"] = pitch_t.cpu().numpy()
            if "pitchf" in self.onnx_inputs and nsff0_t is not None:
                feed["pitchf"] = nsff0_t.cpu().numpy()
            out_wav = self.onnx_sess.run(None, feed)[0].squeeze()
            return np.asarray(out_wav, dtype=np.float32), self.tgt_sr

        assert self.net_g is not None
        p_len_t = torch.tensor([p_len], device=self.device, dtype=torch.long)
        sid_t = torch.tensor([0], device=self.device, dtype=torch.long)
        out_t = self.net_g.infer(feats, p_len_t, pitch_t, nsff0_t, sid_t)
        out_wav = out_t[0, 0].detach().float().cpu().numpy()
        return out_wav, self.tgt_sr
