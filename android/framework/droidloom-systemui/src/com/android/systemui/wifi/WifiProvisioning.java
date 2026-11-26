/* Copyright 2026 Droidloom. SPDX-License-Identifier: GPL-3.0-or-later */
package com.android.systemui.wifi;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.net.wifi.WifiConfiguration;
import android.net.wifi.WifiInfo;
import android.net.wifi.WifiManager;
import android.net.wifi.SupplicantState;
import android.os.Handler;
import android.os.Looper;
import android.os.UserManager;
import android.util.Log;

/**
 * Keeps the cell joined to Droidloom's host link. Android may restore a saved
 * network disabled, or start before credential-encrypted Wi-Fi storage is
 * available, so a one-shot "provisioned" bit is not sufficient.
 */
public final class WifiProvisioning {
    private static final String TAG = "DroidloomWifi";
    private static final String SSID = "\"Droidloom\"";
    // Wi-Fi reads its saved networks after the user unlocks; until then
    // addNetwork fails, so a few attempts follow the unlock.
    private static final long RETRY_MS = 2000;
    private static final int ATTEMPTS = 30;

    private final Context context;
    private final Handler main = new Handler(Looper.getMainLooper());
    private BroadcastReceiver unlocked;
    private BroadcastReceiver connectionChanged;
    private int attempts;

    public WifiProvisioning(Context context) {
        this.context = context;
    }

    public void start() {
        connectionChanged = new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                attempts = 0;
                main.removeCallbacksAndMessages(null);
                main.postDelayed(WifiProvisioning.this::attempt, RETRY_MS);
            }
        };
        IntentFilter connectivity = new IntentFilter(WifiManager.NETWORK_STATE_CHANGED_ACTION);
        connectivity.addAction(WifiManager.WIFI_STATE_CHANGED_ACTION);
        context.registerReceiver(connectionChanged, connectivity, Context.RECEIVER_NOT_EXPORTED);
        if (context.getSystemService(UserManager.class).isUserUnlocked()) {
            main.post(this::attempt);
            return;
        }
        unlocked = new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                context.unregisterReceiver(unlocked);
                unlocked = null;
                attempt();
            }
        };
        context.registerReceiver(unlocked, new IntentFilter(Intent.ACTION_USER_UNLOCKED),
                Context.RECEIVER_NOT_EXPORTED);
    }

    public void close() {
        if (unlocked != null) context.unregisterReceiver(unlocked);
        unlocked = null;
        if (connectionChanged != null) context.unregisterReceiver(connectionChanged);
        connectionChanged = null;
        main.removeCallbacksAndMessages(null);
    }

    private void attempt() {
        WifiManager wifi = context.getSystemService(WifiManager.class);
        WifiInfo current = wifi.getConnectionInfo();
        if (SSID.equals(current.getSSID())
                && current.getSupplicantState() == SupplicantState.COMPLETED) {
            attempts = 0;
            return;
        }
        if (!wifi.isWifiEnabled()) {
            wifi.setWifiEnabled(true);
            retry();
            return;
        }

        int networkId = savedDroidloomNetwork(wifi);
        if (networkId < 0) networkId = addDroidloomNetwork(wifi);
        if (networkId < 0) {
            retry();
            return;
        }

        // disableOthers=true selects the network now. Passing false merely
        // marks it enabled and can leave a restored cell disconnected forever.
        if (!wifi.enableNetwork(networkId, true) || !wifi.reconnect()) {
            retry();
            return;
        }
        Log.i(TAG, "Wi-Fi on, Droidloom network selected");
    }

    private int savedDroidloomNetwork(WifiManager wifi) {
        for (WifiConfiguration config : wifi.getConfiguredNetworks()) {
            if (SSID.equals(config.SSID)) return config.networkId;
        }
        return -1;
    }

    private int addDroidloomNetwork(WifiManager wifi) {
        WifiConfiguration config = new WifiConfiguration();
        config.SSID = SSID;
        config.setSecurityParams(WifiConfiguration.SECURITY_TYPE_OPEN);
        // The link's address is the cell's own; a random one would only be
        // refused by the missing vendor HAL.
        config.macRandomizationSetting = WifiConfiguration.RANDOMIZATION_NONE;
        return wifi.addNetwork(config);
    }

    private void retry() {
        if (++attempts < ATTEMPTS) {
            main.postDelayed(this::attempt, RETRY_MS);
        } else {
            Log.e(TAG, "Wi-Fi did not reconnect to the Droidloom network");
        }
    }
}
