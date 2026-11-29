#ifndef AB_RING_BUFFER_H
#define AB_RING_BUFFER_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// Lock-free single-producer/single-consumer stereo float ring.
/// The network queue writes interleaved frames; the audio render callback
/// reads planar frames. Indices are atomic; capacity is a power of two.
typedef struct ABRingBuffer ABRingBuffer;

ABRingBuffer *ABRingBufferCreate(uint32_t capacityFrames);
void ABRingBufferDestroy(ABRingBuffer *ring);

/// Writes up to `frames` interleaved stereo frames. Returns frames written.
uint32_t ABRingBufferWriteInterleaved(ABRingBuffer *ring,
                                      const float *samples,
                                      uint32_t frames);

/// Reads up to `frames` frames into planar buffers, zero-filling any shortfall.
/// Returns the number of real frames read (the remainder is silence).
uint32_t ABRingBufferReadPlanar(ABRingBuffer *ring,
                                float *left,
                                float *right,
                                uint32_t frames);

/// Frames currently queued.
uint32_t ABRingBufferAvailable(const ABRingBuffer *ring);

/// Suspends or resumes the producer. While suspended, writes return 0.
/// The flag is atomic so the producer queue can set it before an asynchronous
/// reset and the resetting queue can clear it afterwards.
void ABRingBufferSetSuspended(ABRingBuffer *ring, bool suspended);

/// Drops queued audio. Only call while the render callback is stopped and the
/// producer is suspended (see `ABRingBufferSetSuspended`).
void ABRingBufferReset(ABRingBuffer *ring);

#ifdef __cplusplus
}
#endif

#endif /* AB_RING_BUFFER_H */
