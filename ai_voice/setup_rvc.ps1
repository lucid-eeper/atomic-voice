$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$VenvDir = Join-Path $Root ".venv"
$ModelsDir = Join-Path $Root "models"
$PyExe = Join-Path $VenvDir "Scripts\python.exe"

Write-Host "=== Atomic Voice AI Engine (RVC CUDA) Setup ===" -ForegroundColor Cyan

if (-not (Test-Path $ModelsDir)) {
    New-Item -ItemType Directory -Path $ModelsDir -Force | Out-Null
}

$uvCmd = Get-Command uv -ErrorAction SilentlyContinue
if (-not (Test-Path $PyExe)) {
    Write-Host "[1/4] Creating Python 3.12 virtual environment at $VenvDir..." -ForegroundColor Yellow
    if ($uvCmd) {
        & $uvCmd.Source venv $VenvDir --python 3.12
        if ($LASTEXITCODE -ne 0) {
            & py -3.12 -m venv $VenvDir
        }
    } else {
        & py -3.12 -m venv $VenvDir
    }
    if (-not (Test-Path $PyExe)) {
        throw "Failed to create Python 3.12 venv at $VenvDir"
    }
}

Write-Host "[2/4] Installing PyTorch (CUDA) + RVC runtime dependencies..." -ForegroundColor Yellow
# Exact versions, so every install gets the same, tested packages (taken from a
# working install on 2026-12-20). Change them together and test before a release.
$torchPkgs = @("torch==2.6.0", "torchaudio==2.6.0")
$pkgs = @(
    "numpy==2.5.5",
    "scipy==1.18.1",
    "transformers==5.27.1",
    "safetensors==0.8.0",
    "faiss-cpu==1.16.1",
    "onnxruntime==1.32.0",
    "huggingface-hub==2.7.0"
)

if ($uvCmd) {
    & $uvCmd.Source pip install --python $PyExe @torchPkgs --index-url https://download.pytorch.org/whl/cu124
    if ($LASTEXITCODE -ne 0) {
        & $uvCmd.Source pip install --python $PyExe @torchPkgs --index-url https://download.pytorch.org/whl/cu126
    }
    & $uvCmd.Source pip install --python $PyExe @pkgs
} else {
    & $PyExe -m pip install --upgrade pip
    & $PyExe -m pip install @torchPkgs --index-url https://download.pytorch.org/whl/cu124
    if ($LASTEXITCODE -ne 0) {
        & $PyExe -m pip install @torchPkgs --index-url https://download.pytorch.org/whl/cu126
    }
    & $PyExe -m pip install @pkgs
}

Write-Host "[3/4] Downloading ContentVec & RMVPE base models..." -ForegroundColor Yellow
$dlScript = @'
import os
from pathlib import Path
from huggingface_hub import hf_hub_download, snapshot_download

models_dir = Path(os.environ["AV_MODELS_DIR"])
cv_dir = models_dir / "contentvec"
rmvpe_path = models_dir / "rmvpe.pt"

if not (cv_dir / "model.safetensors").exists() and not (cv_dir / "pytorch_model.bin").exists():
    print("Downloading lengyue233/content-vec-best...")
    snapshot_download(repo_id="lengyue233/content-vec-best", local_dir=str(cv_dir))
else:
    print("ContentVec already present.")

if not rmvpe_path.exists():
    print("Downloading rmvpe.pt...")
    hf_hub_download(repo_id="lj1995/VoiceConversionWebUI", filename="rmvpe.pt", local_dir=str(models_dir))
else:
    print("rmvpe.pt already present.")
'@

$env:AV_MODELS_DIR = $ModelsDir
$dlScript | & $PyExe -
if ($LASTEXITCODE -ne 0) {
    throw "Failed to download base AI models"
}

Write-Host "[4/4] Verifying CUDA & RVC worker..." -ForegroundColor Yellow
$verifyScript = @'
import torch
print("PyTorch:", torch.__version__, "CUDA available:", torch.cuda.is_available())
if torch.cuda.is_available():
    print("GPU:", torch.cuda.get_device_name(0))
import rvc_infer
print("rvc_infer import: OK")
'@
$env:PYTHONPATH = $Root
$verifyScript | & $PyExe -
if ($LASTEXITCODE -ne 0) {
    throw "Verification failed"
}

Write-Host "=== Setup Complete! Drop .pth/.onnx models into voices\ and click REFRESH ===" -ForegroundColor Green
