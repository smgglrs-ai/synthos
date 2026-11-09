#!/usr/bin/env python3
"""Train a small MNIST MLP and emit the SynthOS infer blob.

Architecture: 784 -> H -> 10, relu on the hidden layer, argmax on
logits (inference-time; training uses softmax cross-entropy).

Output blob (little-endian f32, layout documented in
programs/infer/src/main.rs):
    W1: H x 784   (row-major)
    b1: H
    W2: 10 x H    (row-major)
    b2: 10
    N: u32        (number of test vectors)
    per vector: 784 f32 pixels (normalized /255), u32 label
"""
import gzip, struct
import numpy as np

H = 48  # hidden width — accuracy/speed tradeoff for QEMU TCG

def load(path, labels=False):
    with gzip.open(path) as f:
        magic = struct.unpack('>I', f.read(4))[0]
        if labels:
            n = struct.unpack('>I', f.read(4))[0]
            return np.frombuffer(f.read(n), dtype=np.uint8)
        n, r, c = struct.unpack('>III', f.read(12))
        return np.frombuffer(f.read(n * r * c), dtype=np.uint8).reshape(n, r * c)

X = load('train-images-idx3-ubyte.gz').astype(np.float32) / 255.0
y = load('train-labels-idx1-ubyte.gz', labels=True).astype(np.int64)
Xt = load('t10k-images-idx3-ubyte.gz').astype(np.float32) / 255.0
yt = load('t10k-labels-idx1-ubyte.gz', labels=True).astype(np.int64)
print(f"train {X.shape}, test {Xt.shape}, hidden {H}")

rng = np.random.default_rng(42)
W1 = (rng.standard_normal((H, 784)) * np.sqrt(2.0 / 784)).astype(np.float32)
b1 = np.zeros(H, dtype=np.float32)
W2 = (rng.standard_normal((10, H)) * np.sqrt(2.0 / H)).astype(np.float32)
b2 = np.zeros(10, dtype=np.float32)

# Train: mini-batch SGD, softmax cross-entropy
def softmax(z):
    z = z - z.max(axis=1, keepdims=True)
    e = np.exp(z)
    return e / e.sum(axis=1, keepdims=True)

lr, epochs, bs = 0.1, 12, 64
n = X.shape[0]
for ep in range(epochs):
    perm = rng.permutation(n)
    tot_loss = 0.0
    for i in range(0, n, bs):
        idx = perm[i:i+bs]
        xb, yb = X[idx], y[idx]
        h = np.maximum(xb @ W1.T + b1, 0)          # (bs, H)
        logits = h @ W2.T + b2                      # (bs, 10)
        p = softmax(logits.astype(np.float64)).astype(np.float32)
        p[np.arange(len(idx)), yb] -= 1.0
        p /= len(idx)
        gW2 = p.T @ h; gb2 = p.sum(0)
        dh = (p @ W2) * (h > 0)
        gW1 = dh.T @ xb; gb1 = dh.sum(0)
        W2 -= lr * gW2; b2 -= lr * gb2
        W1 -= lr * gW1; b1 -= lr * gb1
    # Eval
    h = np.maximum(Xt @ W1.T + b1, 0)
    pred = (h @ W2.T + b2).argmax(1)
    acc = (pred == yt).mean()
    print(f"epoch {ep+1}: test acc {acc:.4f}")

# Pick test vectors: a deterministic sample, one per digit if possible
chosen = []
for d in range(10):
    chosen.append(int(np.where(yt == d)[0][3]))  # 4th occurrence of each digit
# A couple of extra
chosen += [int(np.where(yt == 7)[0][10]), int(np.where(yt == 3)[0][20])]

out = b''
out += W1.astype('<f4').tobytes()
out += b1.astype('<f4').tobytes()
out += W2.astype('<f4').tobytes()
out += b2.astype('<f4').tobytes()
out += struct.pack('<I', len(chosen))
for i in chosen:
    out += Xt[i].astype('<f4').tobytes()
    out += struct.pack('<I', int(yt[i]))
    # Host reference: the argmax prediction AND the raw logits,
    # so the OS-side execution can be verified against this
    # oracle at the system boundary (not just argmax agreement)
    lg = (np.maximum(Xt[i] @ W1.T + b1, 0) @ W2.T + b2).astype(np.float32)
    out += struct.pack('<I', int(lg.argmax()))
    out += lg.astype('<f4').tobytes()
    srt = np.sort(lg)[::-1]
    print(f"  vector {i}: label {yt[i]} host-pred {int(lg.argmax())} "
          f"top={srt[0]:.3f} margin={srt[0]-srt[1]:.3f}")

with open('mnist_blob.bin', 'wb') as f:
    f.write(out)
print(f"blob: {len(out)} bytes ({len(out)/1024:.0f} KiB)")
