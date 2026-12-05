package fr.d6soft.mathis;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.IBinder;

/**
 * Service au premier plan : il ne fait rien lui-même, il garde le
 * processus en vie quand l'app passe en arrière-plan, pour que la
 * synchronisation Rust (IDLE sur l'INBOX) continue et signale les arrivées.
 */
public class MathisService extends Service {
    static final String CANAL = "veille";
    static final int ID = 1;

    /**
     * La notification de veille ; son chiffre (setNumber) est celui des non-lus,
     * que le lanceur reprend en pastille s'il le gère.
     */
    static Notification veille(android.content.Context ctx, int nonLus) {
        return new Notification.Builder(ctx, CANAL)
                .setSmallIcon(android.R.drawable.ic_dialog_email)
                .setContentTitle("Mathis")
                .setContentText(nonLus == 0 ? "À l'écoute de la boîte de réception" : nonLus + " non lu" + (nonLus > 1 ? "s" : ""))
                .setNumber(nonLus)
                .setOngoing(true)
                .build();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel(CANAL, "Veille de la boîte", NotificationManager.IMPORTANCE_MIN));
        startForeground(ID, veille(this, 0), ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING);
        // Sans l'activité, la bibliothèque Rust ne tourne pas : inutile de
        // relancer le service seul si le système tue le processus.
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
