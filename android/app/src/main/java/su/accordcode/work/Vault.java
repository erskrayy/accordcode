package su.accordcode.work;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import org.json.JSONObject;

/** Keystore-backed AEAD; each opaque token is bound to its project ID and server origin. */
final class Vault {
    private static final String ALIAS = "accordcode.workspace.tokens.v1";
    private static synchronized SecretKey key(boolean create) throws Exception {
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        SecretKey existing = (SecretKey) ks.getKey(ALIAS, null);
        if (existing != null) return existing;
        if (!create) throw new IllegalStateException("Workspace token is unavailable.");
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        generator.init(new KeyGenParameterSpec.Builder(ALIAS,
            KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256).build());
        return generator.generateKey();
    }
    private static byte[] aad(String id, Endpoint endpoint) {
        return (id + "\n" + endpoint.origin).getBytes(StandardCharsets.UTF_8);
    }
    static JSONObject encrypt(String id, Endpoint endpoint, String token) throws Exception {
        ApiClient.requireToken(token);
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key(true));
        cipher.updateAAD(aad(id, endpoint));
        return new JSONObject()
            .put("iv", Base64.encodeToString(cipher.getIV(), Base64.NO_WRAP))
            .put("ciphertext", Base64.encodeToString(cipher.doFinal(token.getBytes(StandardCharsets.UTF_8)), Base64.NO_WRAP));
    }
    static String decrypt(String id, Endpoint endpoint, JSONObject encoded) throws Exception {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        byte[] iv = Base64.decode(encoded.getString("iv"), Base64.NO_WRAP);
        if (iv.length != 12) throw new IllegalArgumentException("Invalid encrypted workspace token.");
        cipher.init(Cipher.DECRYPT_MODE, key(false), new GCMParameterSpec(128, iv));
        cipher.updateAAD(aad(id, endpoint));
        String token = new String(cipher.doFinal(Base64.decode(encoded.getString("ciphertext"), Base64.NO_WRAP)), StandardCharsets.UTF_8);
        ApiClient.requireToken(token);
        return token;
    }
}
