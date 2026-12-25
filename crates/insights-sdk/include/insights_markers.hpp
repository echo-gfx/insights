#pragma once
// Optional C++17 marker sinks. Enable only the APIs already used by the engine.
// Register one with insights_set_marker_hook(recorder, Sink::emit, &sink).
// Keep command buffers, sinks and calling thread stable for a complete scope.
#include "insights.h"

#ifdef INSIGHTS_MARKERS_VULKAN
#include <vulkan/vulkan.h>
namespace insights {
struct VulkanMarkers {
    VkCommandBuffer commands{};
    PFN_vkCmdBeginDebugUtilsLabelEXT begin_label{};
    PFN_vkCmdEndDebugUtilsLabelEXT end_label{};

    static void emit(void *user, bool begin, uint64_t, const char *name) noexcept {
        auto &sink = *static_cast<VulkanMarkers *>(user);
        if (!sink.commands || !sink.begin_label || !sink.end_label) return;
        if (begin) {
            VkDebugUtilsLabelEXT label{};
            label.sType = VK_STRUCTURE_TYPE_DEBUG_UTILS_LABEL_EXT;
            label.pLabelName = name;
            sink.begin_label(sink.commands, &label);
        } else {
            sink.end_label(sink.commands);
        }
    }
};
}
#endif

#ifdef INSIGHTS_MARKERS_PIX
#include <d3d12.h>
#include <pix3.h>
namespace insights {
struct PixMarkers {
    ID3D12GraphicsCommandList *commands{};
    static void emit(void *user, bool begin, uint64_t, const char *name) noexcept {
        auto *list = static_cast<PixMarkers *>(user)->commands;
        if (!list) return;
        if (begin) {
            PIXBeginEvent(list, PIX_COLOR(64, 188, 179), "%s", name);
        } else {
            PIXEndEvent(list);
        }
    }
};
}
#endif

#ifdef INSIGHTS_MARKERS_TRACY
#ifndef TRACY_ENABLE
#error "Build your Tracy client and this translation unit with TRACY_ENABLE"
#endif
#include <tracy/Tracy.hpp>
#include <optional>
#include <array>
#include <cstring>
namespace insights {
// No allocations for the stack. Deeper scopes remain in the Echo recording.
template<size_t MaxDepth = 64>
struct TracyMarkers {
    std::array<std::optional<tracy::ScopedZone>, MaxDepth> zones{};
    size_t depth = 0;
    static void emit(void *user, bool begin, uint64_t pass, const char *name) noexcept {
        auto &sink = *static_cast<TracyMarkers *>(user);
        if (begin) {
            if (sink.depth++ >= MaxDepth) return;
            // Put the name in the source location. A later ZoneName override
            // is visible in Tracy but omitted by tracy-csvexport 0.11.1.
            const size_t len = std::strlen(name);
            constexpr size_t overhead = 12 + sizeof(__FILE__) + sizeof(__func__);
            if (len > 65535 - overhead) return;
            auto &zone = sink.zones[sink.depth - 1];
            zone.emplace(__LINE__, __FILE__, sizeof(__FILE__) - 1,
                         __func__, sizeof(__func__) - 1, name, len);
            zone->Value(pass);
        } else if (sink.depth && --sink.depth < MaxDepth) {
            sink.zones[sink.depth].reset();
        }
    }
};
}
#endif

#ifdef INSIGHTS_PERFETTO_CATEGORY
// Include the application's Perfetto category definitions before this file.
// Define INSIGHTS_PERFETTO_CATEGORY as a string literal in that registry.
#include <perfetto.h>
namespace insights {
struct PerfettoMarkers {
    static void emit(void *, bool begin, uint64_t pass, const char *name) noexcept {
        if (begin) {
            TRACE_EVENT_BEGIN(INSIGHTS_PERFETTO_CATEGORY, perfetto::DynamicString(name),
                              "pass_id", pass);
        } else {
            TRACE_EVENT_END(INSIGHTS_PERFETTO_CATEGORY);
        }
    }
};
}
#endif
