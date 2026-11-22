// SPDX-License-Identifier: GPL-3.0-only
package prismrust.legacy;

import java.applet.Applet;
import java.awt.Dimension;
import java.awt.event.WindowAdapter;
import java.awt.event.WindowEvent;
import java.io.File;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.util.Arrays;
import javax.swing.JFrame;
import net.minecraft.Launcher;

/** Starts the Minecraft 1.5.2 applet on the selected Java 8 runtime. */
public final class LegacyApplet {
    private static final int FALLBACK_ARGS_START = 9;

    public static void main(String[] args) throws Exception {
        if (args.length < FALLBACK_ARGS_START) {
            throw new IllegalArgumentException("Missing legacy applet launch settings");
        }

        File directory = new File(System.getProperty("user.dir"));
        System.setProperty("minecraft.applet.TargetDirectory", directory.getPath());
        Class<?> game = Class.forName("net.minecraft.client.Minecraft");
        configureGameDirectory(game, directory);

        boolean demo = Boolean.parseBoolean(args[8]);
        try {
            showApplet(args, demo);
        } catch (ReflectiveOperationException | RuntimeException | LinkageError error) {
            if (demo) {
                throw error;
            }
            System.err.println("Legacy applet failed; trying the Minecraft main class");
            error.printStackTrace();
            String[] gameArgs = Arrays.copyOfRange(args, FALLBACK_ARGS_START, args.length);
            game.getMethod("main", String[].class).invoke(null, (Object) gameArgs);
        }
    }

    private static void configureGameDirectory(Class<?> game, File directory) throws Exception {
        for (Field field : game.getDeclaredFields()) {
            int modifiers = field.getModifiers();
            if (field.getType() == File.class && Modifier.isStatic(modifiers)
                    && Modifier.isPrivate(modifiers) && !Modifier.isFinal(modifiers)) {
                field.setAccessible(true);
                field.set(null, directory);
                return;
            }
        }
    }

    private static void showApplet(String[] args, boolean demo) throws ReflectiveOperationException {
        Class<?> appletClass = Class.forName("net.minecraft.client.MinecraftApplet");
        Applet applet = Applet.class.cast(appletClass.getConstructor().newInstance());
        Launcher launcher = new Launcher(applet);
        launcher.setParameter("username", args[1]);
        launcher.setParameter("sessionid", args[2]);
        launcher.setParameter("stand-alone", "true");
        launcher.setParameter("fullscreen", "false");
        if (demo) {
            launcher.setParameter("demo", "true");
        } else if (!args[6].isEmpty()) {
            launcher.setParameter("server", args[6]);
            launcher.setParameter("port", args[7]);
        }

        JFrame frame = new JFrame(args[0]);
        try {
            frame.setDefaultCloseOperation(JFrame.DO_NOTHING_ON_CLOSE);
            frame.addWindowListener(new WindowAdapter() {
                @Override public void windowClosing(WindowEvent event) {
                    closeApplet(launcher);
                }
            });
            frame.add(launcher);
            launcher.setPreferredSize(new Dimension(Integer.parseInt(args[3]), Integer.parseInt(args[4])));
            frame.pack();
            frame.setLocationRelativeTo(null);
            if (Boolean.parseBoolean(args[5])) {
                frame.setExtendedState(JFrame.MAXIMIZED_BOTH);
            }
            launcher.init();
            launcher.start();
            frame.setVisible(true);
        } catch (RuntimeException | LinkageError error) {
            frame.dispose();
            throw error;
        }
    }

    private static void closeApplet(Launcher launcher) {
        Thread timeout = new Thread(() -> {
            try {
                Thread.sleep(30_000);
                System.exit(0);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
        }, "applet-shutdown-timeout");
        timeout.setDaemon(true);
        timeout.start();
        try {
            launcher.stop();
        } finally {
            try {
                launcher.destroy();
            } finally {
                System.exit(0);
            }
        }
    }
}
