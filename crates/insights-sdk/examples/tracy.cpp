// Build against a matching Tracy client. Capture with fixtures/tracy.toml.
#define INSIGHTS_MARKERS_TRACY
#include "insights_markers.hpp"
#include <chrono>
#include <thread>

static uint64_t now_ns() {
    using namespace std::chrono;
    return duration_cast<nanoseconds>(steady_clock::now().time_since_epoch()).count();
}

int main() {
    auto *recorder = insights_create(128);
    insights::TracyMarkers<> sink;
    bool ok = insights_set_marker_hook(recorder, sink.emit, &sink);
    for (unsigned i = 0; ok && i < 120; ++i) {
        ok &= insights_frame_begin(recorder, i, now_ns());
        ok &= insights_pass_begin(recorder, 3, "Draw units", now_ns());
        std::this_thread::sleep_for(std::chrono::milliseconds(8));
        ok &= insights_pass_end(recorder, now_ns());
        ok &= insights_frame_end(recorder, now_ns());
        FrameMark;
    }
    ok &= insights_set_marker_hook(recorder, nullptr, nullptr);
    insights_destroy(recorder);
    return ok && !sink.depth ? 0 : 1;
}
