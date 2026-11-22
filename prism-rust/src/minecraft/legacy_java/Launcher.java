// SPDX-License-Identifier: GPL-3.0-only
package net.minecraft;

import java.applet.Applet;
import java.applet.AppletStub;
import java.awt.BorderLayout;
import java.net.MalformedURLException;
import java.net.URL;
import java.util.HashMap;
import java.util.Map;

/** The applet container shape expected by early Forge. */
public final class Launcher extends Applet implements AppletStub {
    private final Map<String, String> params = new HashMap<>();
    private Applet wrappedApplet;
    private boolean active;

    public Launcher(Applet applet) {
        setLayout(new BorderLayout());
        attach(applet);
    }

    private void attach(Applet applet) {
        wrappedApplet = applet;
        applet.setStub(this);
        add(applet, BorderLayout.CENTER);
    }

    public void replace(Applet replacement) {
        remove(wrappedApplet);
        attach(replacement);
        init();
        start();
        validate();
    }

    public void setParameter(String name, String value) {
        params.put(name, value);
    }

    @Override public void init() { wrappedApplet.init(); }
    @Override public void start() { wrappedApplet.start(); active = true; }
    @Override public void stop() { wrappedApplet.stop(); active = false; }
    @Override public void destroy() { wrappedApplet.destroy(); }
    @Override public boolean isActive() { return active; }
    @Override public String getParameter(String name) { return params.get(name); }
    @Override public void appletResize(int width, int height) { wrappedApplet.setSize(width, height); }
    @Override public URL getDocumentBase() { return getCodeBase(); }

    @Override public URL getCodeBase() {
        try {
            return new URL("http://www.minecraft.net/game/");
        } catch (MalformedURLException error) {
            throw new AssertionError(error);
        }
    }
}
