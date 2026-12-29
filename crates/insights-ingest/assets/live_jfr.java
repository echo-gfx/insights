import com.sun.tools.attach.VirtualMachine;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.lang.reflect.Array;
import java.time.Duration;
import java.time.Instant;
import java.time.ZonedDateTime;
import java.util.Collection;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import javax.management.remote.JMXConnectionNotification;
import javax.management.remote.JMXConnector;
import javax.management.remote.JMXConnectorFactory;
import javax.management.remote.JMXServiceURL;
import jdk.jfr.Timespan;
import jdk.jfr.Timestamp;
import jdk.jfr.ValueDescriptor;
import jdk.jfr.consumer.RecordedEvent;
import jdk.jfr.consumer.RecordedObject;
import jdk.management.jfr.RemoteRecordingStream;

public final class live_jfr {
    private static final long MAX_RECORDING_BYTES = 64L * 1024L * 1024L;

    private static String quote(String text) {
        StringBuilder out = new StringBuilder(text.length() + 2).append('"');
        for (int i = 0; i < text.length(); i++) {
            char ch = text.charAt(i);
            switch (ch) {
                case '"' -> out.append("\\\"");
                case '\\' -> out.append("\\\\");
                case '\b' -> out.append("\\b");
                case '\f' -> out.append("\\f");
                case '\n' -> out.append("\\n");
                case '\r' -> out.append("\\r");
                case '\t' -> out.append("\\t");
                default -> {
                    if (ch < 0x20) {
                        out.append(String.format("\\u%04x", (int) ch));
                    } else {
                        out.append(ch);
                    }
                }
            }
        }
        return out.append('"').toString();
    }

    private static String jsonField(RecordedObject object, ValueDescriptor field, int depth) {
        String name = field.getName();
        if (field.getAnnotation(Timespan.class) != null) {
            try {
                Duration duration = object.getDuration(name);
                if (duration != null) return quote(duration.toString());
            } catch (RuntimeException ignored) {
                // Fall back to raw value serialization if the JDK rejects a sentinel field.
            }
        }
        if (field.getAnnotation(Timestamp.class) != null) {
            try {
                Instant instant = object.getInstant(name);
                if (instant != null) return quote(instant.toString());
            } catch (RuntimeException ignored) {
                // Fall back to raw value serialization if the JDK rejects a sentinel field.
            }
        }
        return json(object.getValue(name), depth);
    }

    private static String json(Object value, int depth) {
        if (value == null || depth > 12) return "null";
        if (value instanceof String text) return quote(text);
        if (value instanceof Boolean) return value.toString();
        if (value instanceof Number number) {
            double numeric = number.doubleValue();
            return Double.isFinite(numeric) ? number.toString() : "null";
        }
        if (value instanceof Duration || value instanceof Instant || value instanceof ZonedDateTime) {
            return quote(value.toString());
        }
        if (value instanceof Enum<?> item) return quote(item.name());
        if (value instanceof RecordedEvent event) {
            StringBuilder out = new StringBuilder("{")
                .append(quote("startTime"))
                .append(':')
                .append(quote(event.getStartTime().toString()))
                .append(',')
                .append(quote("duration"))
                .append(':')
                .append(quote(event.getDuration().toString()));
            for (var field : event.getFields()) {
                String name = field.getName();
                if (name.equals("startTime") || name.equals("duration")) continue;
                out.append(',')
                    .append(quote(name))
                    .append(':')
                    .append(jsonField(event, field, depth + 1));
            }
            return out.append('}').toString();
        }
        if (value instanceof RecordedObject object) {
            StringBuilder out = new StringBuilder("{");
            boolean first = true;
            for (var field : object.getFields()) {
                if (!first) out.append(',');
                first = false;
                out.append(quote(field.getName())).append(':');
                out.append(jsonField(object, field, depth + 1));
            }
            return out.append('}').toString();
        }
        if (value instanceof Collection<?> values) {
            StringBuilder out = new StringBuilder("[");
            boolean first = true;
            for (Object item : values) {
                if (!first) out.append(',');
                first = false;
                out.append(json(item, depth + 1));
            }
            return out.append(']').toString();
        }
        if (value instanceof Map<?, ?> values) {
            StringBuilder out = new StringBuilder("{");
            boolean first = true;
            for (var item : values.entrySet()) {
                if (!(item.getKey() instanceof String key)) continue;
                if (!first) out.append(',');
                first = false;
                out.append(quote(key)).append(':').append(json(item.getValue(), depth + 1));
            }
            return out.append('}').toString();
        }
        if (value.getClass().isArray()) {
            StringBuilder out = new StringBuilder("[");
            for (int i = 0; i < Array.getLength(value); i++) {
                if (i > 0) out.append(',');
                out.append(json(Array.get(value, i), depth + 1));
            }
            return out.append(']').toString();
        }
        return quote(value.toString());
    }

    private static void emit(RecordedEvent event) {
        String record = "{\"type\":" + quote(event.getEventType().getName())
            + ",\"values\":" + json(event, 0) + "}";
        synchronized (System.out) {
            System.out.println(record);
            System.out.flush();
        }
    }

    public static void main(String[] args) throws Exception {
        if (args.length != 1) throw new IllegalArgumentException("expected target JVM PID");
        long targetPid = Long.parseLong(args[0]);
        VirtualMachine vm = VirtualMachine.attach(args[0]);
        String address;
        try {
            address = vm.getAgentProperties().getProperty(
                "com.sun.management.jmxremote.localConnectorAddress");
            if (address == null) address = vm.startLocalManagementAgent();
        } finally {
            vm.detach();
        }

        CountDownLatch done = new CountDownLatch(1);
        JMXConnector connector = JMXConnectorFactory.connect(new JMXServiceURL(address));
        connector.addConnectionNotificationListener(
            (notification, handback) -> {
                String type = notification.getType();
                if (JMXConnectionNotification.CLOSED.equals(type)
                        || JMXConnectionNotification.FAILED.equals(type)) {
                    done.countDown();
                }
            },
            null,
            null
        );
        try (RemoteRecordingStream stream = new RemoteRecordingStream(
                connector.getMBeanServerConnection())) {
            stream.setMaxSize(MAX_RECORDING_BYTES);
            String[] eventNames = {
                "jdk.GarbageCollection", "jdk.GCPhasePause", "jdk.ThreadPark",
                "jdk.ThreadSleep", "jdk.JavaMonitorEnter", "jdk.JavaMonitorWait",
                "jdk.ExecutionSample", "jdk.NativeMethodSample", "jdk.ObjectAllocationSample",
                "jdk.CPULoad", "jdk.SocketRead", "jdk.SocketWrite", "jdk.FileRead", "jdk.FileWrite"
            };
            for (String name : eventNames) stream.enable(name).withoutThreshold();
            stream.enable("jdk.ExecutionSample").withPeriod(Duration.ofMillis(20));
            stream.enable("jdk.NativeMethodSample").withPeriod(Duration.ofMillis(20));
            stream.enable("jdk.ObjectAllocationSample").withPeriod(Duration.ofMillis(50));
            stream.enable("jdk.CPULoad").withPeriod(Duration.ofSeconds(1));
            stream.onEvent(live_jfr::emit);
            stream.onFlush(() -> {
                synchronized (System.out) {
                    System.out.println("{\"_control\":\"flush\"}");
                    System.out.flush();
                }
            });
            stream.onError(error -> {
                synchronized (System.out) {
                    System.out.println("{\"_error\":" + quote(error.toString()) + "}");
                    System.out.flush();
                }
                done.countDown();
            });
            stream.onClose(done::countDown);
            ProcessHandle.of(targetPid).ifPresent(proc -> proc.onExit().thenRun(done::countDown));
            Thread stopWatcher = new Thread(() -> {
                try (BufferedReader input = new BufferedReader(new InputStreamReader(System.in))) {
                    String command;
                    while ((command = input.readLine()) != null && !"STOP".equals(command)) {}
                } catch (Exception ignored) {
                    // Treat stdin failure as a stop signal.
                } finally {
                    done.countDown();
                }
            }, "jfr-stop-watcher");
            stopWatcher.setDaemon(true);
            stopWatcher.start();
            stream.startAsync();
            synchronized (System.out) {
                System.out.println("{\"_control\":\"ready\"}");
                System.out.flush();
            }
            done.await();
        } finally {
            connector.close();
        }
    }
}
