# O app não usa reflexão: as regras padrão do Android bastam (componentes do manifesto já são
# mantidos pelas regras geradas pelo AAPT).
# Remove logs de depuração/detalhe do release.
-assumenosideeffects class android.util.Log {
    public static int v(...);
    public static int d(...);
}
