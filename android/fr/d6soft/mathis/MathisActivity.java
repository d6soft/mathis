package fr.d6soft.mathis;

import android.app.AlertDialog;
import android.app.NativeActivity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.text.InputType;
import android.view.WindowManager;
import android.widget.EditText;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;

/**
 * Mathis Android. NativeActivity n'a pas d'InputConnection : le
 * clavier virtuel s'y affiche mais n'y tape rien. La saisie passe donc par une
 * boîte native, dont le texte revient au code Rust par texteSaisi.
 */
public class MathisActivity extends NativeActivity {
    static {
        // Les méthodes natives se résolvent dans la bibliothèque déjà chargée
        // par NativeActivity : le chargement ici la rend visible à la JVM.
        System.loadLibrary("mathis");
    }

    private static native void texteSaisi(long jeton, String texte);
    private static native void aRediger(String lien, String[] pieces);

    private static final String COURRIER = "courrier";
    private int suivante = 100;

    @Override
    protected void onCreate(Bundle etat) {
        super.onCreate(etat);
        if (Build.VERSION.SDK_INT >= 33) {
            requestPermissions(new String[] {"android.permission.POST_NOTIFICATIONS"}, 1);
        }
        getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(COURRIER, "Nouveaux messages", NotificationManager.IMPORTANCE_DEFAULT));
        startForegroundService(new Intent(this, MathisService.class));
        rediger(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        rediger(intent);
    }

    /**
     * Messagerie : un lien mailto ou un partage devient un seul lien
     * mailto (destinataires, sujet, corps), que Rust analyse ; les fichiers
     * partagés sont copiés dans le cache, Rust les lit puis les efface.
     */
    private void rediger(Intent i) {
        String action = i == null ? null : i.getAction();
        if (!Intent.ACTION_SENDTO.equals(action) && !Intent.ACTION_VIEW.equals(action)
                && !Intent.ACTION_SEND.equals(action) && !Intent.ACTION_SEND_MULTIPLE.equals(action)) {
            return;
        }
        Uri d = i.getData();
        StringBuilder lien = new StringBuilder(d != null && "mailto".equalsIgnoreCase(d.getScheme()) ? d.toString() : "mailto:");
        ajouter(lien, "to", i.getStringArrayExtra(Intent.EXTRA_EMAIL));
        ajouter(lien, "cc", i.getStringArrayExtra(Intent.EXTRA_CC));
        ajouter(lien, "bcc", i.getStringArrayExtra(Intent.EXTRA_BCC));
        ajouter(lien, "subject", i.getStringExtra(Intent.EXTRA_SUBJECT));
        CharSequence texte = i.getCharSequenceExtra(Intent.EXTRA_TEXT);
        ajouter(lien, "body", texte == null ? null : texte.toString());
        ArrayList<Uri> flux = new ArrayList<>();
        if (Intent.ACTION_SEND_MULTIPLE.equals(action)) {
            ArrayList<Uri> l = i.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
            if (l != null) flux.addAll(l);
        } else if (Intent.ACTION_SEND.equals(action)) {
            Uri u = i.getParcelableExtra(Intent.EXTRA_STREAM);
            if (u != null) flux.add(u);
        }
        ArrayList<String> pieces = new ArrayList<>();
        for (int n = 0; n < flux.size(); n++) {
            Uri u = flux.get(n);
            // Seulement le content:// d'une autre app : un file:// ou une URI de
            // Mathis ferait joindre ses propres fichiers privés (comptes, cache).
            if (!"content".equals(u.getScheme()) || u.getAuthority() == null
                    || u.getAuthority().startsWith(getPackageName())) {
                android.util.Log.w("mathis", "pièce partagée refusée : " + u);
                continue;
            }
            String type = getContentResolver().getType(u);
            // Un sous-dossier par pièce : deux fichiers du même nom ne s'écrasent pas.
            File dossier = new File(getCacheDir(), "partage/" + System.nanoTime() + "-" + n);
            File f = new File(dossier, nomDe(u));
            try (InputStream in = getContentResolver().openInputStream(u)) {
                dossier.mkdirs();
                try (OutputStream out = new FileOutputStream(f)) {
                    byte[] tampon = new byte[65536];
                    for (int lu; (lu = in.read(tampon)) > 0; ) out.write(tampon, 0, lu);
                }
                pieces.add((type == null ? "application/octet-stream" : type) + "\t" + f.getAbsolutePath());
            } catch (Exception e) {
                android.util.Log.w("mathis", "pièce partagée " + u + " : " + e);
            }
        }
        aRediger(lien.toString(), pieces.toArray(new String[0]));
        // Traité une fois : une rotation ou un retour ne le rouvre pas.
        i.setAction(Intent.ACTION_MAIN);
    }

    private static void ajouter(StringBuilder lien, String cle, String... valeurs) {
        if (valeurs == null) return;
        for (String v : valeurs) {
            if (v == null || v.isEmpty()) continue;
            lien.append(lien.indexOf("?") < 0 ? '?' : '&').append(cle).append('=').append(Uri.encode(v));
        }
    }

    /** Le nom affiché du fichier partagé, sans séparateur de dossier. */
    private String nomDe(Uri u) {
        String nom = null;
        try (Cursor c = getContentResolver().query(u, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) nom = c.getString(0);
        } catch (Exception e) {
            // Pas de nom : on prend la fin de l'URI.
        }
        if (nom == null || nom.isEmpty()) nom = u.getLastPathSegment();
        if (nom == null || nom.isEmpty()) nom = "piece";
        return nom.replace('/', '_');
    }

    /** Un lien du message, contrôlé côté Rust. Appelée depuis Rust. */
    public void ouvrirLien(final String url) {
        runOnUiThread(() -> {
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
            } catch (android.content.ActivityNotFoundException e) {
                android.util.Log.w("Mathis", "aucun navigateur pour le lien");
            }
        });
    }

    /** Les non-lus sur la notification de veille. Appelée depuis Rust. */
    public void pastille(final int nonLus) {
        getSystemService(NotificationManager.class).notify(MathisService.ID, MathisService.veille(this, nonLus));
    }

    /** Un message arrivé : notification qui rouvre l'app. Appelée depuis Rust. */
    public void notifier(final String titre, final String texte) {
        Intent ouvrir = new Intent(this, MathisActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent pi = PendingIntent.getActivity(this, 0, ouvrir, PendingIntent.FLAG_IMMUTABLE);
        Notification n = new Notification.Builder(this, COURRIER)
                .setSmallIcon(android.R.drawable.ic_dialog_email)
                .setContentTitle(titre)
                .setContentText(texte)
                .setContentIntent(pi)
                .setAutoCancel(true)
                .build();
        getSystemService(NotificationManager.class).notify(suivante++, n);
    }

    /** genre : 0 texte, 1 secret, 2 multiligne (le corps d'un message). */
    public void demanderTexte(final long jeton, final String titre, final String initial, final int genre) {
        runOnUiThread(() -> {
            EditText champ = new EditText(this);
            if (genre == 2) {
                champ.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                        | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);
                champ.setMinLines(6);
                champ.setMaxLines(14);
            } else {
                champ.setInputType(InputType.TYPE_CLASS_TEXT
                        | (genre == 1 ? InputType.TYPE_TEXT_VARIATION_PASSWORD : InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS));
            }
            champ.setText(initial);
            AlertDialog boite = new AlertDialog.Builder(this)
                    .setTitle(titre)
                    .setView(champ)
                    .setPositiveButton("OK", (d, b) -> texteSaisi(jeton, champ.getText().toString()))
                    .setNegativeButton("Annuler", null)
                    .create();
            boite.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
            boite.show();
            champ.requestFocus();
            // Après l'affichage : la prise du focus replace le curseur en fin de
            // texte. Une réponse s'écrit au-dessus de la citation.
            champ.post(() -> champ.setSelection(genre == 2 ? 0 : initial.length()));
        });
    }
}
