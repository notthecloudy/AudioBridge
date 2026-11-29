#include "RingBuffer.h"

#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

struct ABRingBuffer {
    float *data;             // interleaved stereo, 2 floats per frame
    uint32_t capacity;       // power of two, frames
    uint32_t mask;
    _Atomic uint64_t readIndex;
    _Atomic uint64_t writeIndex;
    _Atomic bool suspended;
};

static uint32_t next_power_of_two(uint32_t value) {
    if (value < 2) { return 2; }
    value--;
    value |= value >> 1;
    value |= value >> 2;
    value |= value >> 4;
    value |= value >> 8;
    value |= value >> 16;
    return value + 1;
}

ABRingBuffer *ABRingBufferCreate(uint32_t capacityFrames) {
    ABRingBuffer *ring = (ABRingBuffer *)calloc(1, sizeof(ABRingBuffer));
    if (ring == NULL) { return NULL; }
    ring->capacity = next_power_of_two(capacityFrames);
    ring->mask = ring->capacity - 1;
    ring->data = (float *)calloc((size_t)ring->capacity * 2, sizeof(float));
    if (ring->data == NULL) {
        free(ring);
        return NULL;
    }
    atomic_init(&ring->readIndex, 0);
    atomic_init(&ring->writeIndex, 0);
    atomic_init(&ring->suspended, false);
    return ring;
}

void ABRingBufferDestroy(ABRingBuffer *ring) {
    if (ring == NULL) { return; }
    free(ring->data);
    free(ring);
}

uint32_t ABRingBufferWriteInterleaved(ABRingBuffer *ring,
                                      const float *samples,
                                      uint32_t frames) {
    if (ring == NULL || samples == NULL || frames == 0) { return 0; }
    if (atomic_load_explicit(&ring->suspended, memory_order_acquire)) { return 0; }

    uint64_t write = atomic_load_explicit(&ring->writeIndex, memory_order_relaxed);
    uint64_t read = atomic_load_explicit(&ring->readIndex, memory_order_acquire);
    uint32_t used = (uint32_t)(write - read);
    if (used > ring->capacity) { used = ring->capacity; }

    uint32_t space = ring->capacity - used;
    uint32_t count = frames < space ? frames : space;
    if (count == 0) { return 0; }

    uint32_t start = (uint32_t)(write & ring->mask);
    uint32_t first = ring->capacity - start;
    if (first > count) { first = count; }

    memcpy(&ring->data[(size_t)start * 2], samples, (size_t)first * 2 * sizeof(float));
    if (count > first) {
        memcpy(&ring->data[0], samples + (size_t)first * 2,
               (size_t)(count - first) * 2 * sizeof(float));
    }

    atomic_store_explicit(&ring->writeIndex, write + count, memory_order_release);
    return count;
}

uint32_t ABRingBufferReadPlanar(ABRingBuffer *ring,
                                float *left,
                                float *right,
                                uint32_t frames) {
    if (ring == NULL || frames == 0 || left == NULL || right == NULL) { return 0; }

    uint64_t read = atomic_load_explicit(&ring->readIndex, memory_order_relaxed);
    uint64_t write = atomic_load_explicit(&ring->writeIndex, memory_order_acquire);
    uint32_t available = (uint32_t)(write - read);
    if (available > ring->capacity) { available = ring->capacity; }

    uint32_t count = frames < available ? frames : available;
    uint32_t start = (uint32_t)(read & ring->mask);
    uint32_t first = ring->capacity - start;
    if (first > count) { first = count; }

    for (uint32_t i = 0; i < first; i++) {
        left[i] = ring->data[(size_t)(start + i) * 2];
        right[i] = ring->data[(size_t)(start + i) * 2 + 1];
    }
    for (uint32_t i = first; i < count; i++) {
        uint32_t source = i - first;
        left[i] = ring->data[(size_t)source * 2];
        right[i] = ring->data[(size_t)source * 2 + 1];
    }
    if (count < frames) {
        memset(left + count, 0, (size_t)(frames - count) * sizeof(float));
        memset(right + count, 0, (size_t)(frames - count) * sizeof(float));
    }

    if (count > 0) {
        atomic_store_explicit(&ring->readIndex, read + count, memory_order_release);
    }
    return count;
}

uint32_t ABRingBufferAvailable(const ABRingBuffer *ring) {
    if (ring == NULL) { return 0; }
    uint64_t write = atomic_load_explicit(&ring->writeIndex, memory_order_acquire);
    uint64_t read = atomic_load_explicit(&ring->readIndex, memory_order_acquire);
    uint64_t used = write - read;
    return used > ring->capacity ? ring->capacity : (uint32_t)used;
}

void ABRingBufferSetSuspended(ABRingBuffer *ring, bool suspended) {
    if (ring == NULL) { return; }
    atomic_store_explicit(&ring->suspended, suspended, memory_order_release);
}

void ABRingBufferReset(ABRingBuffer *ring) {
    if (ring == NULL) { return; }
    atomic_store_explicit(&ring->readIndex, 0, memory_order_release);
    atomic_store_explicit(&ring->writeIndex, 0, memory_order_release);
}
