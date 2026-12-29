#include "tracy_bridge.hpp"

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <exception>
#include <memory>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include "TracyFileRead.hpp"
#include "TracyFileWrite.hpp"
#include "TracyWorker.hpp"

namespace {

void write_error(char* err_buf, size_t err_buf_len, const char* msg) {
    if (!err_buf || err_buf_len == 0) {
        return;
    }
    if (!msg) {
        err_buf[0] = '\0';
        return;
    }
    std::snprintf(err_buf, err_buf_len, "%s", msg);
}

const char* safe_cstr(const char* s) {
    return s ? s : "";
}

const char* gpu_backend_label(tracy::GpuContextType type) {
    switch (type) {
        case tracy::GpuContextType::OpenGl:
            return "OpenGL";
        case tracy::GpuContextType::Vulkan:
            return "Vulkan";
        case tracy::GpuContextType::OpenCL:
            return "OpenCL";
        case tracy::GpuContextType::Direct3D12:
            return "Direct3D 12";
        case tracy::GpuContextType::Direct3D11:
            return "Direct3D 11";
        case tracy::GpuContextType::Metal:
            return "Metal";
        case tracy::GpuContextType::CUDA:
            return "CUDA";
        case tracy::GpuContextType::Rocprof:
            return "ROCm";
        case tracy::GpuContextType::WebGPU:
            return "WebGPU";
        case tracy::GpuContextType::Custom:
            return "Custom";
        default:
            return "";
    }
}

const char* plot_unit_label(tracy::PlotValueFormatting format) {
    switch (format) {
        case tracy::PlotValueFormatting::Memory:
            return "bytes";
        case tracy::PlotValueFormatting::Percentage:
            return "%";
        case tracy::PlotValueFormatting::Watt:
            return "W";
        case tracy::PlotValueFormatting::Number:
        default:
            return "";
    }
}

void emit_cpu_zone(
    tracy::Worker& worker,
    const tracy::ZoneEvent& ev,
    uint16_t depth,
    int64_t cutoff,
    const InsightsTracyCallbacks* cb,
    void* ctx
) {
    const int64_t start = ev.Start();
    // Expired parents include their entire subtree. Keep crossing and
    // unfinished zones with their original timestamps and nesting.
    if (cutoff > 0 && ev.IsEndValid() && ev.End() <= cutoff && start < cutoff) return;
    int64_t end = worker.GetZoneEnd(ev);
    const bool open = cb->on_snapshot_complete && !ev.IsEndValid();
    if (open) {
        end = std::max(end, worker.GetLastTime());
    }
    if (start >= 0 && end >= start && cb->on_cpu_zone) {
        const auto& srcloc = worker.GetSourceLocation(ev.SrcLoc());
        const char* name = safe_cstr(worker.GetZoneName(ev, srcloc));
        const char* function_name = srcloc.function.active ? safe_cstr(worker.GetString(srcloc.function)) : "";
        const char* file_name = srcloc.file.active ? safe_cstr(worker.GetString(srcloc.file)) : "";
        const char* text = "";
        if (worker.HasZoneExtra(ev)) {
            const auto& extra = worker.GetZoneExtra(ev);
            if (extra.text.Active()) {
                text = safe_cstr(worker.GetString(extra.text));
            }
        }
        const InsightsTracyZone zone{
            start, end, name, function_name, file_name, srcloc.line, depth, ev.SrcLoc(), open
        };
        cb->on_cpu_zone(ctx, &zone, text);
    }

    if (ev.HasChildren() && depth < 1024) {
        const auto& children = worker.GetZoneChildren(ev.Child());
        if (children.is_magic()) {
            const auto& vec = *reinterpret_cast<const tracy::Vector<tracy::ZoneEvent>*>(&children);
            for (const auto& child : vec) {
                emit_cpu_zone(worker, child, static_cast<uint16_t>(depth + 1), cutoff, cb, ctx);
            }
        } else {
            for (const auto& child_ptr : children) {
                emit_cpu_zone(worker, *child_ptr, static_cast<uint16_t>(depth + 1), cutoff, cb, ctx);
            }
        }
    }
}

void emit_gpu_zone(
    tracy::Worker& worker,
    const tracy::GpuEvent& ev,
    uint64_t cpu_tid,
    uint16_t depth,
    int64_t cutoff,
    const InsightsTracyCallbacks* cb,
    void* ctx
) {
    const int64_t gpu_start = ev.GpuStart();
    if (cutoff > 0 && ev.GpuEnd() >= 0 && ev.GpuEnd() <= cutoff && gpu_start < cutoff) return;
    int64_t gpu_end = worker.GetZoneEnd(ev);
    const bool open = cb->on_snapshot_complete && ev.GpuEnd() < 0;
    if (open) {
        gpu_end = std::max(gpu_end, worker.GetLastTime());
    }
    if (gpu_start >= 0 && gpu_end >= gpu_start && cb->on_gpu_zone) {
        const auto& srcloc = worker.GetSourceLocation(ev.SrcLoc());
        const char* name = safe_cstr(worker.GetZoneName(ev));
        const char* function_name = srcloc.function.active ? safe_cstr(worker.GetString(srcloc.function)) : "";
        const char* file_name = srcloc.file.active ? safe_cstr(worker.GetString(srcloc.file)) : "";
        const InsightsTracyZone zone{
            gpu_start, gpu_end, name, function_name, file_name, srcloc.line, depth, ev.SrcLoc(), open
        };
        cb->on_gpu_zone(ctx, &zone, ev.CpuStart(), cpu_tid);
    }

    if (ev.Child() >= 0 && depth < 1024) {
        const auto& children = worker.GetGpuChildren(ev.Child());
        if (children.is_magic()) {
            const auto& vec = *reinterpret_cast<const tracy::Vector<tracy::GpuEvent>*>(&children);
            for (const auto& child : vec) {
                emit_gpu_zone(worker, child, cpu_tid, static_cast<uint16_t>(depth + 1), cutoff, cb, ctx);
            }
        } else {
            for (const auto& child_ptr : children) {
                emit_gpu_zone(worker, *child_ptr, cpu_tid, static_cast<uint16_t>(depth + 1), cutoff, cb, ctx);
            }
        }
    }
}

void emit_worker_snapshot(
    tracy::Worker& worker,
    const InsightsTracyCallbacks* cb,
    void* ctx,
    int64_t cutoff = 0
) {
    if (cb->on_snapshot_begin) cb->on_snapshot_begin(ctx);
    if (cb->on_meta) {
        InsightsTracySessionMeta meta{};
        meta.capture_name = worker.GetCaptureName().c_str();
        meta.capture_program = worker.GetCaptureProgram().c_str();
        meta.host_info = worker.GetHostInfo().c_str();
        meta.pid = worker.GetPid();
        const auto* base_frames = worker.GetFramesBase();
        meta.first_time = (!worker.IsOnDemand()
            || (base_frames && worker.GetFrameCount(*base_frames) > 2))
            ? worker.GetFirstTime()
            : 0;
        meta.last_time = worker.GetLastTime();
        meta.trace_version = worker.GetTraceVersion();
        meta.capture_time = worker.GetCaptureTime();
        cb->on_meta(ctx, &meta);
    }

    if (cb->on_frame) {
        auto emit_frames = [&](const tracy::FrameData* frames) {
            if (!frames || worker.GetFrameCount(*frames) == 0) return false;
            const bool base = frames->name == 0;
            const size_t first = base ? (worker.IsOnDemand() ? 2 : 1) : 0;
            const size_t count = frames->continuous
                ? worker.GetFrameCount(*frames) - 1 : worker.GetFullFrameCount(*frames);
            const uint64_t offset = worker.GetFrameOffset();
            bool emitted = false;
            for (size_t i = first; i < count; ++i) {
                const int64_t begin = worker.GetFrameBegin(*frames, i);
                const int64_t end = worker.GetFrameEnd(*frames, i);
                if (begin >= 0 && end > begin) {
                    // Keep the selected frame stream even when its last
                    // complete frame has just rolled out of the window.
                    emitted = true;
                    if (end <= cutoff) continue;
                    const uint64_t number = base ? (offset ? i + offset - 1 : i) : i + 1;
                    cb->on_frame(ctx, number, begin, end);
                }
            }
            return emitted;
        };
        if (!emit_frames(worker.GetFramesBase())) {
            for (const auto* candidate : worker.GetFrames()) {
                if (candidate != worker.GetFramesBase() && emit_frames(candidate)) break;
            }
        }
    }

    for (const auto* thread : worker.GetThreadData()) {
        if (!thread) continue;
        const auto& timeline = thread->timeline;
        if (timeline.empty()) continue;
        const char* thread_name = safe_cstr(worker.GetThreadName(thread->id));
        if (cb->on_cpu_thread_begin) cb->on_cpu_thread_begin(ctx, thread->id, thread_name);
        if (timeline.is_magic()) {
            const auto& vec = *reinterpret_cast<const tracy::Vector<tracy::ZoneEvent>*>(&timeline);
            for (const auto& ev : vec) emit_cpu_zone(worker, ev, 0, cutoff, cb, ctx);
        } else {
            for (const auto& ev_ptr : timeline) emit_cpu_zone(worker, *ev_ptr, 0, cutoff, cb, ctx);
        }
        if (cb->on_cpu_thread_end) cb->on_cpu_thread_end(ctx);
    }

    uint32_t gpu_idx = 0;
    for (const auto* gpu : worker.GetGpuData()) {
        if (!gpu) {
            ++gpu_idx;
            continue;
        }
        const char* name = gpu->name.Active() ? safe_cstr(worker.GetString(gpu->name)) : "";
        const char* backend = gpu_backend_label(gpu->type);
        if (cb->on_gpu_ctx_begin) cb->on_gpu_ctx_begin(ctx, gpu_idx, name, backend);
        for (const auto& entry : gpu->threadData) {
            const auto& timeline = entry.second.timeline;
            if (timeline.empty()) continue;
            const uint64_t cpu_tid = gpu->thread != 0 ? gpu->thread : entry.first;
            if (timeline.is_magic()) {
                const auto& vec = *reinterpret_cast<const tracy::Vector<tracy::GpuEvent>*>(&timeline);
                for (const auto& ev : vec) emit_gpu_zone(worker, ev, cpu_tid, 0, cutoff, cb, ctx);
            } else {
                for (const auto& ev_ptr : timeline) emit_gpu_zone(worker, *ev_ptr, cpu_tid, 0, cutoff, cb, ctx);
            }
        }
        if (cb->on_gpu_ctx_end) cb->on_gpu_ctx_end(ctx);
        ++gpu_idx;
    }

    for (const auto* plot : worker.GetPlots()) {
        if (!plot || plot->data.empty()) continue;
        const char* name = safe_cstr(worker.GetString(plot->name));
        const char* unit = plot_unit_label(plot->format);
        if (cb->on_plot_begin) cb->on_plot_begin(ctx, name, unit);
        if (cb->on_plot_sample) {
            for (const auto& item : plot->data) {
                if (item.time.Val() >= cutoff) cb->on_plot_sample(ctx, item.time.Val(), item.val);
            }
        }
        if (cb->on_plot_end) cb->on_plot_end(ctx);
    }
}

}  // namespace

extern "C" int32_t insights_tracy_parse_file(
    const char* path,
    const InsightsTracyCallbacks* cb,
    void* ctx,
    char* err_buf,
    size_t err_buf_len
) {
    if (!path || !cb) {
        write_error(err_buf, err_buf_len, "invalid null path or callback table");
        return 1;
    }

    try {
        std::unique_ptr<tracy::FileRead> reader(tracy::FileRead::Open(path));
        if (!reader) {
            write_error(err_buf, err_buf_len, "failed to open Tracy file");
            return 2;
        }

        tracy::Worker worker(*reader, tracy::EventType::All, false, false);

        emit_worker_snapshot(worker, cb, ctx);

        return 0;
    } catch (const tracy::NotTracyDump&) {
        write_error(err_buf, err_buf_len, "file is not a valid Tracy dump");
        return 3;
    } catch (const tracy::FileReadError&) {
        write_error(err_buf, err_buf_len, "I/O error while reading Tracy dump");
        return 4;
    } catch (const tracy::UnsupportedVersion& e) {
        char buf[128];
        std::snprintf(buf, sizeof(buf), "unsupported Tracy file version %d", e.version);
        write_error(err_buf, err_buf_len, buf);
        return 5;
    } catch (const tracy::LegacyVersion& e) {
        char buf[128];
        std::snprintf(buf, sizeof(buf), "legacy Tracy file version %d is not supported", e.version);
        write_error(err_buf, err_buf_len, buf);
        return 6;
    } catch (const tracy::LoadFailure& e) {
        write_error(err_buf, err_buf_len, e.msg.c_str());
        return 7;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 8;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception while reading Tracy dump");
        return 9;
    }
}

extern "C" int32_t insights_tracy_stream(
    const char* address,
    uint16_t port,
    int64_t memory_limit_bytes,
    uint32_t snapshot_interval_ms,
    const InsightsTracyCallbacks* cb,
    void* ctx,
    char* err_buf,
    size_t err_buf_len
) {
    if (!address || !cb || !cb->should_stop || !cb->on_snapshot_complete) {
        write_error(err_buf, err_buf_len, "invalid address, callback table, or stop callback");
        return 1;
    }
    if (port == 0 || memory_limit_bytes <= 0 || snapshot_interval_ms == 0) {
        write_error(err_buf, err_buf_len, "invalid Tracy stream port, memory limit, or interval");
        return 1;
    }

    try {
        while (!cb->should_stop(ctx)) {
            tracy::Worker worker(address, port, memory_limit_bytes);
            const auto connect_deadline = std::chrono::steady_clock::now()
                + std::chrono::seconds(15);
            while (!cb->should_stop(ctx) && !worker.HasData()) {
                if (std::chrono::steady_clock::now() >= connect_deadline) {
                    worker.Disconnect();
                    write_error(err_buf, err_buf_len,
                        "timed out waiting for Tracy data; verify the host, port, and TRACY_ON_DEMAND target");
                    return 10;
                }
                std::this_thread::sleep_for(std::chrono::milliseconds(25));
            }
            if (cb->should_stop(ctx)) {
                worker.Disconnect();
                break;
            }

            if (cb->on_segment_begin) cb->on_segment_begin(ctx);
            const auto interval = std::chrono::milliseconds(snapshot_interval_ms);
            const auto poll_step = std::chrono::milliseconds(25);
            int64_t cutoff = 0;
            auto snapshot = [&]() {
                // Bound retries if incoming traffic exceeds the rate of a
                // complete pass. The cutoff survives into the next refresh.
                for (int pass = 0; pass < 3; ++pass) {
                    {
                        auto lock = worker.ObtainLockForMainThread();
                        emit_worker_snapshot(worker, cb, ctx, cutoff);
                    }
                    // Building the Rust indexes and waiting on the delivery
                    // queue must never hold the worker's data lock.
                    const auto next = cb->on_snapshot_complete(ctx, cutoff);
                    if (next <= cutoff) break;
                    cutoff = next;
                    if (cb->should_stop(ctx)) break;
                }
            };
            while (!cb->should_stop(ctx) && worker.IsConnected()) {
                const auto next_snapshot = std::chrono::steady_clock::now() + interval;
                snapshot();
                while (!cb->should_stop(ctx) && worker.IsConnected()) {
                    const auto now = std::chrono::steady_clock::now();
                    if (now >= next_snapshot) break;
                    std::this_thread::sleep_until(std::min(next_snapshot, now + poll_step));
                }
            }
            if (worker.HasData()) {
                snapshot();
            }
            if (cb->should_stop(ctx)) {
                worker.Disconnect();
                break;
            }
            if (cb->on_worker_disconnect) cb->on_worker_disconnect(ctx);
        }
        return 0;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 2;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown error while streaming Tracy data");
        return 3;
    }
}

extern "C" int32_t insights_tracy_write_sample_file(
    const char* path,
    char* err_buf,
    size_t err_buf_len
) {
    if (!path) {
        write_error(err_buf, err_buf_len, "invalid null path");
        return 1;
    }

    try {
        std::vector<tracy::Worker::ImportEventTimeline> timeline = {
            {1001, 1000000, "Frame", "frame=0", false, "src/renderer.cpp", 42},
            {1001, 1100000, "ShadowPass", "cascades=4", false, "src/shadow.cpp", 88},
            {1001, 2300000, "ShadowPass", "", true, "src/shadow.cpp", 88},
            {1001, 2400000, "GBufferPass", "draws=128", false, "src/gbuffer.cpp", 115},
            {1001, 4100000, "GBufferPass", "", true, "src/gbuffer.cpp", 115},
            {1001, 4500000, "Frame", "", true, "src/renderer.cpp", 42},
            {1002, 1200000, "CullWorker", "chunks=64", false, "src/cull.cpp", 19},
            {1002, 2900000, "CullWorker", "", true, "src/cull.cpp", 19},
        };
        std::vector<tracy::Worker::ImportEventMessages> messages;
        std::vector<tracy::Worker::ImportEventPlots> plots = {
            {
                "DrawCalls",
                tracy::PlotValueFormatting::Number,
                {{1000000, 96.0}, {2400000, 128.0}, {4500000, 144.0}},
            },
            {
                "VRAM Usage",
                tracy::PlotValueFormatting::Memory,
                {{1000000, 536870912.0}, {4500000, 541065216.0}},
            },
        };
        std::unordered_map<uint64_t, std::string> thread_names = {
            {1001, "MainThread"},
            {1002, "WorkerThread"},
        };

        tracy::Worker worker(
            "echo-sample-capture",
            "EchoEngine",
            timeline,
            messages,
            plots,
            thread_names
        );

        std::unique_ptr<tracy::FileWrite> writer(
            tracy::FileWrite::Open(path, tracy::FileCompression::Zstd, 1, 1)
        );
        if (!writer) {
            write_error(err_buf, err_buf_len, "failed to create sample Tracy file");
            return 2;
        }
        worker.Write(*writer, false);
        writer->Finish();
        return 0;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 3;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception while writing sample Tracy file");
        return 4;
    }
}
