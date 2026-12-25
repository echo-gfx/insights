// Deterministic test fixture. Supply real calibrated query results in an engine.
#include "insights.h"
#include <cstdlib>
#include <cstdio>

static void marker(void *user, bool begin, uint64_t, const char *) {
    // Forward begin/end to vkCmdBeginDebugUtilsLabelEXT / vkCmdEndDebugUtilsLabelEXT,
    // PIXBeginEvent / PIXEndEvent, or your existing Tracy marker implementation.
    *static_cast<int *>(user) += begin ? 1 : -1;
}

int main(int argc, char **argv) {
    auto *trace = insights_create(256);
    int depth = 0;
    insights_set_marker_hook(trace, marker, &depth);
    uint64_t now = 0;
    bool ok = true;
    for (uint64_t frame = 0; frame < 180; ++frame) {
        bool spike = frame == 70 || frame == 110 || frame == 150;
        uint64_t submit = frame + 1000;
        auto end = now + (spike ? 31000000 : 12000000);
        ok &= insights_frame_begin(trace, frame, now);
        if (frame == 0 || frame == 20)
            ok &= insights_checkpoint(trace, frame == 0 ? "Load" : "Street", now);
        ok &= insights_pass_begin(trace, 1, "Render", now + 50000);
        ok &= insights_pass_begin(trace, 2, "GBuffer", now + 100000);
        ok &= insights_pass_end(trace, now + 500000);
        ok &= insights_pass_end(trace, now + 700000);
        ok &= insights_submit(trace, submit, now + 800000, now + 900000);
        ok &= insights_counter(trace, "DrawCalls", "count", now, spike ? 2300 : 800);
        if (spike) ok &= insights_resource(trace, frame, 1048576, true, now + 200000);
        ok &= insights_frame_end(trace, end);
        ok &= insights_gpu_zone(trace, frame, "Graphics Queue", 2, "GBuffer", submit, now + 1100000, end - 1500000);
        now = end;
    }
    const char *file = argc > 1 ? argv[1] : std::getenv("INSIGHTS_OUTPUT");
    ok &= insights_save(trace, file ? file : "engine.json");
    insights_destroy(trace);
    std::printf("Recorded 180 frames\n");
    return ok && !depth ? 0 : 1;
}
